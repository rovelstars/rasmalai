use crate::ast as A;
use crate::project::{self, Entries, ProjectConfig, RegistryConfig};
use diagnostics::{Code, Diagnostic, Span};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex, OnceLock};

pub struct ModuleFile {
    pub path: PathBuf,
    pub key: String,
    pub kind: ModuleKind,
    pub module: Arc<A::Module>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModuleKind {
    Entry,
    Imported,
}

pub struct ModuleGraph {
    pub root: PathBuf,
    pub files: Vec<ModuleFile>,
}


pub struct FnLine {
    pub line: u32,
    pub col: u32,
}

/// Module-path sources referenced by `import ... from "..."` and
/// `export ... from "..."` decls. Native sources (`from native "lib"`)
/// declare foreign functions locally and reference no file.
pub fn module_sources(decls: &[Arc<A::Spanned<A::Decl>>]) -> Vec<(&str, Span)> {
    let mut out = Vec::new();
    for decl in decls {
        match &decl.node {
            A::Decl::Import(A::ImportDecl { source: A::ImportSource::Module(s), source_span, .. }) => {
                out.push((s.as_str(), *source_span));
            }
            A::Decl::ExportFrom(A::ExportFromDecl {
                source: A::ImportSource::Module(s),
                source_span,
                ..
            }) => {
                out.push((s.as_str(), *source_span));
            }
            _ => {}
        }
    }
    out
}

/// Local names declared by the named/default+named clause of a native import.
pub fn native_import_locals(clause: &A::ImportClause) -> Vec<String> {
    native_import_locals_arc(clause).iter().map(|s| s.to_string()).collect()
}

/// Local names declared by the named clause of a runtime import. Runtime
/// imports only allow the plain named form; the combiner treats them like
/// native locals (identity-mapped, never re-exported).
pub fn runtime_import_locals(clause: &A::ImportClause) -> Vec<String> {
    match clause {
        A::ImportClause::Named(specs) => specs.iter().map(import_local_name).collect(),
        _ => Vec::new(),
    }
}

fn mangle(key: &str, name: &str) -> String {
    if key.is_empty() {
        name.to_string()
    } else {
        format!("{key}.{name}")
    }
}

fn export_key(key: &str) -> &str {
    // Foundation declarations keep the prelude namespace so compiler paths
    // such as `std.prelude.Result` stay stable across the package split.
    if key == "std.foundation" {
        "std.prelude"
    } else {
        key
    }
}

fn is_foundation_type_name(name: &str) -> bool {
    matches!(
        name,
        "Int"
            | "Int64"
            | "Int32"
            | "Int16"
            | "Int8"
            | "UInt"
            | "UInt64"
            | "UInt32"
            | "UInt16"
            | "UInt8"
            | "Short"
            | "Byte"
            | "Float"
            | "Float64"
            | "Float32"
            | "FastFloat"
            | "FastFloat64"
            | "FastFloat32"
            | "Bool"
            | "String"
            | "Char"
            | "Array"
            | "Any"
            | "Void"
            | "Null"
            | "GenRef"
            | "Pointer"
            | "Address"
            | "Range"
    )
}

fn package_label(path: &Path) -> String {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(STD_SCOPE) {
        let top = rest.split('/').next().unwrap_or(rest);
        return format!("@std/{top}");
    }
    let start = if path.is_dir() {
        path
    } else {
        path.parent().unwrap_or_else(|| Path::new("."))
    };
    if let Some(root) = project::find_project_root(start)
        && let Ok(Some(cfg)) = ProjectConfig::load_from_dir(&root)
    {
        return cfg.name.clone();
    }
    start
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[derive(Clone, Debug)]
struct ExportEntry {
    mangled: String,
    private: bool,
    is_macro: bool,
}
/// Local name bound by an import specifier for module-local use.
pub fn import_local_name(spec: &A::ImportSpecifier) -> String {
    import_local_name_arc(spec).to_string()
}

fn import_local_name_arc(spec: &A::ImportSpecifier) -> Arc<str> {
    if let Some(sig) = &spec.native_fn {
        return sig.alias.clone().unwrap_or_else(|| sig.name.clone());
    }
    spec.alias.clone().unwrap_or_else(|| spec.name.clone())
}

fn native_import_locals_arc(clause: &A::ImportClause) -> Vec<Arc<str>> {
    match clause {
        A::ImportClause::Named(specs) | A::ImportClause::DefaultAndNamed(_, specs) => {
            specs.iter().map(import_local_name_arc).collect()
        }
        _ => Vec::new(),
    }
}

fn native_local_names_arc(sigs: &[A::NativeFnSig]) -> Vec<Arc<str>> {
    sigs.iter().map(|s| s.alias.clone().unwrap_or_else(|| s.name.clone())).collect()
}

/// Local names declared by a native function signature list.
pub fn native_local_names(sigs: &[A::NativeFnSig]) -> Vec<String> {
    native_local_names_arc(sigs).iter().map(|s| s.to_string()).collect()
}

/// True for decls erased during qualify-and-merge (module re-exports,
/// local export lists, default-export expressions). Native declarations
/// are retained so later passes see the foreign signatures.
pub fn is_erasable_decl(decl: &A::Decl) -> bool {
    match decl {
        A::Decl::Import(d) => matches!(d.source, A::ImportSource::Module(_)),
        A::Decl::ExportFrom(d) => matches!(d.source, A::ImportSource::Module(_)),
        A::Decl::ExportList(_) | A::Decl::ExportDefault(_) => true,
        _ => false,
    }
}

pub fn merged_decl_files(graph: &ModuleGraph) -> diagnostics::DeclFiles {
    let mut out = diagnostics::DeclFiles::new();
    for f in &graph.files {
        for decl in f.module.decls.iter() {
            if is_erasable_decl(&decl.node) {
                continue;
            }
            let key = (decl.span.start, decl.span.end);
            if out.contains_key(&key) {
                out.remove(&key);
            } else {
                out.insert(key, f.path.clone());
            }
        }
    }
    out
}

fn line_starts(src: &str) -> Vec<u32> {
    let mut starts = vec![0u32];
    for (i, b) in src.bytes().enumerate() {
        if b == b'\n' {
            starts.push(i as u32 + 1);
        }
    }
    starts
}

fn line_col_at(starts: &[u32], src_len: usize, offset: u32) -> (u32, u32) {
    let off = offset.min(src_len as u32);
    let idx = starts.partition_point(|&s| s <= off);
    let line = idx.max(1) as u32;
    let start = starts[line as usize - 1];
    (line, off - start + 1)
}

pub fn fn_lines(graph: &ModuleGraph) -> BTreeMap<Arc<str>, FnLine> {
    let mut out = BTreeMap::new();
    for f in &graph.files {
        let src = std::fs::read_to_string(&f.path).unwrap_or_default();
        let starts = line_starts(&src);
        let mangled = |name: &Arc<str>| {
            if f.key.is_empty() {
                Arc::clone(name)
            } else {
                Arc::from(format!("{}.{}", f.key, name))
            }
        };
        for decl in f.module.decls.iter() {
            match &decl.node {
                A::Decl::Fn(d) => {
                    let (line, col) = line_col_at(&starts, src.len(), decl.span.start);
                    out.insert(mangled(&d.name), FnLine { line, col });
                }
                A::Decl::Class { name, members, .. }
                | A::Decl::Struct { name, members, .. } => {
                    let cname = mangled(name);
                    for mem in members {
                        let key = match &mem.node {
                            A::ClassMember::Method(m) => Arc::from(format!("{cname}.{}", m.name)),
                            A::ClassMember::Init { .. } => {
                                Arc::from(format!("{cname}.init"))
                            }
                            A::ClassMember::Deinit(_) => Arc::from(format!("{cname}.deinit")),
                            A::ClassMember::OnReload { .. } => {
                                Arc::from(format!("{cname}.onReload"))
                            }
                            A::ClassMember::Field(_) => continue,
                        };
                        let (line, col) = line_col_at(&starts, src.len(), mem.span.start);
                        out.insert(key, FnLine { line, col });
                    }
                }
                _ => {}
            }
        }
    }
    out
}

struct RefScan {
    names: BTreeSet<Arc<str>>,
    has_async: bool,
    locals: Vec<BTreeSet<Arc<str>>>,
    type_params: Vec<BTreeSet<Arc<str>>>,
}

impl Default for RefScan {
    fn default() -> Self {
        RefScan {
            names: BTreeSet::new(),
            has_async: false,
            locals: Vec::new(),
            type_params: Vec::new(),
        }
    }
}

impl RefScan {
    fn add(&mut self, name: &str) {
        self.names.insert(Arc::from(name));
        if name.contains('.') {
            for seg in name.split('.') {
                self.names.insert(Arc::from(seg));
            }
        }
    }

    fn add_arc(&mut self, name: &Arc<str>) {
        self.names.insert(name.clone());
        if name.contains('.') {
            for seg in name.split('.') {
                self.names.insert(Arc::from(seg));
            }
        }
    }

    fn declare(&mut self, name: &Arc<str>) {
        if let Some(top) = self.locals.last_mut() {
            top.insert(name.clone());
        }
    }

    fn in_locals(&self, name: &str) -> bool {
        self.locals.iter().any(|s| s.contains(name))
    }

    fn in_type_params(&self, name: &str) -> bool {
        self.type_params.iter().any(|s| s.contains(name))
    }

    fn scope<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        self.locals.push(BTreeSet::new());
        let out = f(self);
        self.locals.pop();
        out
    }

    fn with_type_params<T>(&mut self, params: &[std::sync::Arc<str>], f: impl FnOnce(&mut Self) -> T) -> T {
        self.type_params.push(params.iter().map(|p| p.clone()).collect());
        let out = f(self);
        self.type_params.pop();
        out
    }

    fn pattern_binds(p: &A::Pattern, out: &mut Vec<Arc<str>>) {
        match p {
            A::Pattern::Enum { args, .. } => {
                for a in args {
                    match a {
                        A::Pattern::Literal(e) => {
                            if let A::Expr::Ident(n) = &e.node {
                                out.push(n.clone());
                            }
                        }
                        nested => Self::pattern_binds(nested, out),
                    }
                }
            }
            _ => {}
        }
    }

    fn module(&mut self, module: &A::Module) {
        for decl in module.decls.iter() {
            self.decl(decl);
        }
    }

    fn attrs(&mut self, attrs: &[A::Attr]) {
        for attr in attrs {
            for arg in &attr.args {
                self.expr(arg);
            }
        }
    }

    fn decl(&mut self, decl: &A::Spanned<A::Decl>) {
        match &decl.node {
            A::Decl::Class { type_params, extends, with, members, attrs, .. } => {
                self.attrs(attrs);
                self.with_type_params(type_params, |scan| {
                    if let Some(t) = extends {
                        scan.ty(t);
                    }
                    for t in with {
                        scan.ty(t);
                    }
                    for m in members {
                        scan.member(m);
                    }
                });
            }
            A::Decl::Struct { type_params, members, attrs, .. } => {
                self.attrs(attrs);
                self.with_type_params(type_params, |scan| {
                    for m in members {
                        scan.member(m);
                    }
                });
            }
            A::Decl::Trait { members, .. } => {
                for m in members {
                    self.member(m);
                }
            }
            A::Decl::Interface { type_params, members, .. } => {
                self.with_type_params(type_params, |scan| {
                    for m in members {
                        scan.member(m);
                    }
                });
            }
            A::Decl::Extension { target, members, .. } => {
                self.ty(target);
                for m in members {
                    self.member(m);
                }
            }
            A::Decl::Enum { type_params, members, attrs, .. } => {
                self.attrs(attrs);
                self.with_type_params(type_params, |scan| {
                    for m in members {
                        for t in &m.payload {
                            scan.ty(t);
                        }
                    }
                });
            }
            A::Decl::Record { type_params, fields, .. } => {
                self.with_type_params(type_params, |scan| {
                    for f in fields {
                        scan.ty(&f.ty);
                    }
                });
            }
            A::Decl::Fn(f) => self.func(f),
            A::Decl::Const { ty, value, .. } => {
                if let Some(t) = ty {
                    self.ty(t);
                }
                self.expr(value);
            }
            A::Decl::Import(d) => {
                match &d.clause {
                    A::ImportClause::Named(specs) | A::ImportClause::DefaultAndNamed(_, specs) => {
                        for spec in specs {
                            self.add_arc(&spec.name);
                            if let Some(alias) = &spec.alias {
                                self.add_arc(alias);
                            }
                            if let Some(sig) = &spec.native_fn {
                                self.native_sig(sig);
                            }
                        }
                    }
                    A::ImportClause::Default(name) => {
                        self.add_arc(name);
                    }
                    A::ImportClause::Namespace(name) => {
                        self.add_arc(name);
                    }
                    A::ImportClause::Star | A::ImportClause::SideEffect => {}
                }
            }
            A::Decl::ExportFrom(d) => match &d.clause {
                A::ExportClause::Named(specs) => {
                    for spec in specs {
                        self.add_arc(&spec.name);
                        if let Some(alias) = &spec.alias {
                            self.add_arc(alias);
                        }
                    }
                }
                A::ExportClause::All { alias } => {
                    if let Some(alias) = alias {
                        self.add_arc(alias);
                    }
                }
                A::ExportClause::Native(sigs) => {
                    for sig in sigs {
                        self.native_sig(sig);
                    }
                }
            },
            A::Decl::ExportList(specs) => {
                for spec in specs {
                    self.add_arc(&spec.name);
                    if let Some(alias) = &spec.alias {
                        self.add_arc(alias);
                    }
                }
            }
            A::Decl::ExportDefault(d) => self.expr(&d.expr),
            A::Decl::Stmt(s) => {
                self.has_async = true;
                self.stmt(s);
            }
        }
    }

    fn native_sig(&mut self, sig: &A::NativeFnSig) {
        for p in &sig.params {
            if let Some(t) = &p.ty {
                self.ty(t);
            }
            if let Some(d) = &p.default {
                self.expr(d);
            }
        }
        if let Some(t) = &sig.ret {
            self.ty(t);
        }
    }

    fn member(&mut self, m: &A::Spanned<A::ClassMember>) {
        match &m.node {
            A::ClassMember::Field(f) => {
                self.attrs(&f.attrs);
                if let Some(t) = &f.ty {
                    self.ty(t);
                }
                if let Some(v) = &f.value {
                    self.expr(v);
                }
            }
            A::ClassMember::Method(f) => self.func(f),
            A::ClassMember::Init { params, body } | A::ClassMember::OnReload { params, body } => {
                self.scope(|scan| {
                    for p in params {
                        scan.param_decl(p);
                    }
                    scan.block(body);
                });
            }
            A::ClassMember::Deinit(b) => self.block(b),
        }
    }

    fn param(&mut self, p: &A::Param) {
        if let Some(t) = &p.ty {
            self.ty(t);
        }
        if let Some(d) = &p.default {
            self.expr(d);
        }
    }

    fn param_decl(&mut self, p: &A::Param) {
        self.param(p);
        self.declare(&p.name);
    }

    fn func(&mut self, f: &A::FnDecl) {
        if f.is_async {
            self.has_async = true;
        }
        self.attrs(&f.attrs);
        self.with_type_params(&f.type_params, |scan| {
            for p in &f.params {
                if let Some(t) = &p.ty {
                    scan.ty(t);
                }
            }
            if let Some(t) = &f.ret {
                scan.ty(t);
            }
            scan.scope(|scan| {
                for p in &f.params {
                    scan.declare(&p.name);
                }
                for p in &f.params {
                    if let Some(d) = &p.default {
                        scan.expr(d);
                    }
                }
                match &f.body {
                    A::FnBody::Block(b) => scan.block(b),
                    A::FnBody::Expr(e) => scan.expr(e),
                }
            });
        });
    }

    fn ty(&mut self, t: &A::Type) {
        for seg in &t.path {
            if !self.in_type_params(seg) {
                self.add_arc(seg);
            }
        }
        for a in &t.args {
            self.ty(a);
        }
        if let Some(sig) = &t.fn_sig {
            for p in &sig.params {
                self.ty(p);
            }
            if let Some(r) = &sig.ret {
                self.ty(r);
            }
        }
        for x in &t.tuple {
            self.ty(x);
        }
        for x in &t.union {
            self.ty(x);
        }
    }

    fn block(&mut self, b: &A::Block) {
        self.scope(|scan| {
            for s in &b.stmts {
                scan.stmt(s);
            }
        });
    }

    fn stmt(&mut self, s: &A::Spanned<A::Stmt>) {
        match &s.node {
            A::Stmt::Var { ty, value, name, .. } => {
                if let Some(t) = ty {
                    self.ty(t);
                }
                self.expr(value);
                self.declare(name);
            }
            A::Stmt::DestructureTuple { names, ty, value } => {
                if let Some(t) = ty {
                    self.ty(t);
                }
                self.expr(value);
                for n in names {
                    self.declare(n);
                }
            }
            A::Stmt::DestructureRecord { fields, rest, value } => {
                self.expr(value);
                for (_, local) in fields {
                    self.declare(local);
                }
                if let Some(r) = rest {
                    self.declare(r);
                }
            }
            A::Stmt::DestructureArray { names, rest, value } => {
                self.expr(value);
                for n in names.iter().chain(rest.iter()) {
                    self.declare(n);
                }
            }
            A::Stmt::Assign { target, value, .. } => {
                self.expr(target);
                self.expr(value);
            }
            A::Stmt::Expr(e) => self.expr(e),
            A::Stmt::If { cond, then, otherwise } => {
                match cond {
                    A::IfCond::Expr(e) => {
                        self.expr(e);
                        if let A::Expr::Is { base, .. } = &e.node
                            && let A::Expr::Ident(n) = &base.node
                        {
                            let name = n.clone();
                            self.scope(|scan| {
                                scan.declare(&name);
                                scan.block(then);
                            });
                            if let Some(el) = otherwise {
                                match el {
                                    A::Else::Block(b) => self.block(b),
                                    A::Else::If(s) => self.stmt(s),
                                }
                            }
                            return;
                        }
                        self.block(then);
                    }
                    A::IfCond::Let { name, value } => {
                        self.expr(value);
                        self.scope(|scan| {
                            scan.declare(name);
                            scan.block(then);
                        });
                    }
                }
                if let Some(el) = otherwise {
                    match el {
                        A::Else::Block(b) => self.block(b),
                        A::Else::If(s) => self.stmt(s),
                    }
                }
            }
            A::Stmt::For { binding, iter, body } => {
                self.expr(iter);
                let names: Vec<Arc<str>> = match binding {
                    A::ForBinding::One(n) => vec![n.clone()],
                    A::ForBinding::Many(ns) => ns.iter().map(|n| n.clone()).collect(),
                };
                self.scope(|scan| {
                    for n in &names {
                        scan.declare(n);
                    }
                    scan.block(body);
                });
            }
            A::Stmt::While { cond, body } => {
                self.expr(cond);
                self.block(body);
            }
            A::Stmt::DoWhile { body, cond } => {
                self.block(body);
                self.expr(cond);
            }
            A::Stmt::Switch { scrutinee, cases, default } => {
                self.expr(scrutinee);
                let narrow = match &scrutinee.node {
                    A::Expr::Ident(n) => Some(n.clone()),
                    _ => None,
                };
                for c in cases {
                    let mut binds = Vec::new();
                    Self::pattern_binds(&c.pattern, &mut binds);
                    let is_pat = matches!(&c.pattern, A::Pattern::Is(_));
                    if is_pat {
                        if let A::Pattern::Is(t) = &c.pattern {
                            self.ty(t);
                        }
                        if let Some(n) = &narrow {
                            binds.push(n.clone());
                        }
                    }
                    self.scope(|scan| {
                        for b in &binds {
                            scan.declare(b);
                        }
                        if !is_pat {
                            scan.pattern_uses(&c.pattern, &binds);
                        }
                        if let Some(g) = &c.guard {
                            scan.expr(g);
                        }
                        for st in &c.body {
                            scan.stmt(st);
                        }
                    });
                }
                if let Some(stmts) = default {
                    self.scope(|scan| {
                        for st in stmts {
                            scan.stmt(st);
                        }
                    });
                }
            }
            A::Stmt::Return(e) | A::Stmt::Throw(e) => {
                if let Some(e) = e {
                    self.expr(e);
                }
            }
            A::Stmt::Assert(e) => self.expr(e),
            A::Stmt::Defer(b) | A::Stmt::UnsafeBlock(b) => self.block(b),
            A::Stmt::ArenaBlock { arena, body } => {
                self.expr(arena);
                self.block(body);
            }
            A::Stmt::Guard { name, value, otherwise } => {
                self.expr(value);
                self.declare(name);
                self.block(otherwise);
            }
            A::Stmt::Try { body, catch, finally } => {
                self.block(body);
                if let Some((name, b)) = catch {
                    self.scope(|scan| {
                        scan.declare(name);
                        scan.block(b);
                    });
                }
                if let Some(b) = finally {
                    self.block(b);
                }
            }
            A::Stmt::Slot { body, .. } => self.block(body),
            A::Stmt::Spread { value, .. } => self.expr(value),
            A::Stmt::Break
            | A::Stmt::Continue
            | A::Stmt::Fallthrough
            | A::Stmt::Pass
            | A::Stmt::Empty => {}
        }
    }

    fn pattern_uses(&mut self, p: &A::Pattern, bound: &[Arc<str>]) {
        match p {
            A::Pattern::Literal(e) => {
                if let A::Expr::Ident(n) = &e.node {
                    if bound.iter().any(|b| &**b == &**n) {
                        return;
                    }
                }
                self.expr(e);
            }
            A::Pattern::Range { lo, hi, .. } => {
                self.expr(lo);
                self.expr(hi);
            }
            A::Pattern::Enum { path, args } => {
                for seg in path {
                    self.add_arc(seg);
                }
                for a in args {
                    self.pattern_uses(a, bound);
                }
            }
            A::Pattern::Is(t) => self.ty(t),
            A::Pattern::Wildcard => {}
        }
    }

    fn expr(&mut self, e: &A::Spanned<A::Expr>) {
        match &e.node {
            A::Expr::RegexLit { .. } => {}
            A::Expr::Markup(m) => {
                if let Some(callee) = &m.callee {
                    self.expr(callee);
                }
                for t in &m.type_args {
                    self.ty(t);
                }
                for attr in &m.attrs {
                    if let Some(v) = &attr.value {
                        self.expr(v);
                    }
                }
                for child in &m.children {
                    match child {
                        A::MarkupChild::Expr(x) | A::MarkupChild::Element(x) => self.expr(x),
                        A::MarkupChild::Text { .. } => {}
                    }
                }
            }
            A::Expr::Ident(n) => {
                if !self.in_locals(n) {
                    self.add_arc(n);
                    if &**n == "rnx" {
                        self.add("RnxHost");
                    }
                }
            }
            A::Expr::This
            | A::Expr::Super
            | A::Expr::Bool(_)
            | A::Expr::Null
            | A::Expr::Int(_)
            | A::Expr::UInt(_)
            | A::Expr::Float(_)
            | A::Expr::Bytes(_) => {}
            A::Expr::Interp(parts) => {
                for part in parts {
                    if let A::InterpPart::Expr(x) = part {
                        self.expr(x);
                    }
                }
            }
            A::Expr::Array(items) => {
                for i in items {
                    self.expr(&i.expr);
                }
            }
            A::Expr::Record(fields) => {
                for x in fields {
                    self.expr(x.value());
                }
            }
            A::Expr::MapLiteral(entries) => {
                for x in entries {
                    self.expr(x.value());
                }
            }
            A::Expr::Binary { lhs, rhs, .. } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            A::Expr::Unary { rhs, .. } => self.expr(rhs),
            A::Expr::Postfix { expr, .. } => self.expr(expr),
            A::Expr::Ternary { cond, then, otherwise } => {
                self.expr(cond);
                self.expr(then);
                self.expr(otherwise);
            }
            A::Expr::Coalesce { lhs, rhs } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            A::Expr::OptChain { base, field } => {
                self.expr(base);
                self.add_arc(field);
            }
            A::Expr::OptCall { base, field, args } => {
                self.expr(base);
                self.add_arc(field);
                for a in args {
                    self.expr(&a.value);
                }
            }
            A::Expr::Range { lo, hi, .. } => {
                self.expr(lo);
                self.expr(hi);
            }
            A::Expr::Call { callee, type_args, args, trailing } => {
                self.expr(callee);
                for t in type_args {
                    self.ty(t);
                }
                for a in args {
                    self.expr(&a.value);
                }
                if let Some(b) = trailing {
                    self.block(b);
                }
            }
            A::Expr::New { target, type_args, args } => {
                self.add_arc(target);
                for t in type_args {
                    self.ty(t);
                }
                for a in args {
                    self.expr(&a.value);
                }
            }
            A::Expr::Index { base, index } => {
                self.expr(base);
                self.expr(index);
            }
            A::Expr::Member { base, field } => {
                self.expr(base);
                self.add_arc(field);
            }
            A::Expr::Cast { expr, ty } => {
                self.expr(expr);
                self.ty(ty);
            }
            A::Expr::Is { base, target } => {
                self.expr(base);
                self.ty(target);
            }
            A::Expr::ImplicitMember(names) => {
                for n in names {
                    self.add_arc(n);
                }
            }
            A::Expr::Macro { name, args, .. } => {
                self.add(name.strip_suffix('!').unwrap_or(name));
                for a in args {
                    self.expr(a);
                }
            }
            A::Expr::Closure { is_async, params, ret, body, .. } => {
                if *is_async {
                    self.has_async = true;
                }
                for p in params {
                    if let Some(t) = &p.ty {
                        self.ty(t);
                    }
                }
                if let Some(t) = ret {
                    self.ty(t);
                }
                self.scope(|scan| {
                    for p in params {
                        scan.declare(&p.name);
                    }
                    for p in params {
                        if let Some(d) = &p.default {
                            scan.expr(d);
                        }
                    }
                    match body {
                        A::FnBody::Block(b) => scan.block(b),
                        A::FnBody::Expr(x) => scan.expr(x),
                    }
                });
            }
            A::Expr::UnsafeBlock(b) => self.block(b),
            A::Expr::Await(inner) => {
                self.has_async = true;
                self.expr(inner);
            }
            A::Expr::Propagate(inner) => self.expr(inner),
            A::Expr::Tuple(items) => {
                for i in items {
                    self.expr(i);
                }
            }
            A::Expr::TupleGet { base, .. } => self.expr(base),
            A::Expr::Switch { scrutinee, cases, default } => {
                self.expr(scrutinee);
                let narrow = match &scrutinee.node {
                    A::Expr::Ident(n) => Some(n.clone()),
                    _ => None,
                };
                for c in cases {
                    let mut binds = Vec::new();
                    Self::pattern_binds(&c.pattern, &mut binds);
                    let is_pat = matches!(&c.pattern, A::Pattern::Is(_));
                    if is_pat {
                        if let A::Pattern::Is(t) = &c.pattern {
                            self.ty(t);
                        }
                        if let Some(n) = &narrow {
                            binds.push(n.clone());
                        }
                    }
                    self.scope(|scan| {
                        for b in &binds {
                            scan.declare(b);
                        }
                        if !is_pat {
                            scan.pattern_uses(&c.pattern, &binds);
                        }
                        if let Some(g) = &c.guard {
                            scan.expr(g);
                        }
                        match &c.body {
                            A::SwitchExprBody::Expr(x) => scan.expr(x),
                            A::SwitchExprBody::Block(b) => scan.block(b),
                        }
                    });
                }
                if let Some(d) = default {
                    self.scope(|scan| match d {
                        A::SwitchExprBody::Expr(x) => scan.expr(x),
                        A::SwitchExprBody::Block(b) => scan.block(b),
                    });
                }
            }
        }
    }
}

struct PreludeTarget {
    rest: String,
    names: BTreeSet<Arc<str>>,
    keep: bool,
}

fn prelude_targets(prelude: &A::Module) -> Vec<PreludeTarget> {
    let mut out: Vec<PreludeTarget> = Vec::new();
    for decl in prelude.decls.iter() {
        let A::Decl::ExportFrom(d) = &decl.node else { continue };
        let A::ImportSource::Module(source) = &d.source else { continue };
        if !is_std_spec(source) {
            continue;
        }
        let rest = std_rest(source).to_string();
        if rest.is_empty() {
            continue;
        }
        let mut names: BTreeSet<Arc<str>> = BTreeSet::new();
        let mut keep = false;
        match &d.clause {
            A::ExportClause::Named(specs) => {
                for spec in specs {
                    names.insert(spec.name.clone());
                    if let Some(alias) = &spec.alias {
                        names.insert(alias.clone());
                    }
                }
            }
            A::ExportClause::All { alias } => match alias {
                Some(ns) => {
                    names.insert(ns.clone());
                }
                None => {
                    keep = true;
                }
            },
            A::ExportClause::Native(_) => {
                keep = true;
            }
        }
        if let Some(existing) = out.iter_mut().find(|t| t.rest == rest) {
            existing.names.extend(names);
            existing.keep |= keep;
        } else {
            out.push(PreludeTarget { rest, names, keep });
        }
    }
    out
}

fn is_core_catalog_name(name: &str) -> bool {
    is_foundation_type_name(name)
        || matches!(name, "Map" | "Set" | "Error" | "Result" | "Iterator" | "Iterable" | "ArrayIter")
}

fn target_always_kept(
    target: &PreludeTarget,
    scan: &RefScan,
    force_keep: &BTreeSet<String>,
    user_references_io: bool,
) -> bool {
    if target.keep || target.rest == "prelude" {
        return true;
    }
    // Callers that synthesize prelude references after `resolve_owned`
    // pass those rests here: the CLI test and bench harnesses synthesize
    // `std.io.println` calls (frontend/src/bench.rs, frontend/src/harness.rs),
    // and the REPL base module must keep `@std/io` for later evals that
    // reference `println!` without an import. Plain builds pass an empty
    // set and prune `io` when nothing references it.
    if force_keep.contains(&target.rest) {
        return true;
    }
    // Desugar and async lowering synthesize `std.prelude.*` foundation types
    // (Int, Void, Any) whether or not the program names them.
    if target.names.iter().any(|n| is_core_catalog_name(n)) {
        return true;
    }
    if target.names.iter().any(|n| scan.names.contains(n)) {
        return true;
    }
    scan.has_async
        && target
            .names
            .iter()
            .any(|n| matches!(&**n, "Promise" | "PromiseWithResolvers" | "PromiseResult"))
        || (target.rest == "async" && user_references_io)
}

fn is_prelude_seed_path(path: &Path) -> bool {
    let s = path.to_string_lossy();
    s.contains("/prelude/") || s.ends_with("/prelude") || (is_virtual(path) && std_submodule(path).starts_with("prelude"))
}

fn compute_prelude_prune(
    prelude: &A::Module,
    seed: &[(PathBuf, Arc<A::Module>)],
    load_std: &dyn Fn(&str) -> Option<Arc<A::Module>>,
    force_keep: &BTreeSet<String>,
) -> BTreeSet<String> {
    let targets = prelude_targets(prelude);
    if targets.is_empty() {
        return BTreeSet::new();
    }
    let mut scan = RefScan::default();
    let mut required: BTreeSet<String> = BTreeSet::new();
    for (path, module) in seed {
        scan.module(module);
        if is_virtual(path) {
            let rest = std_submodule(path);
            if !rest.is_empty() {
                required.insert(rest);
            }
        }
        let is_prelude_seed = is_prelude_seed_path(path);
        if !is_prelude_seed {
            for (spec, _) in module_sources(&module.decls) {
                if is_std_spec(spec) {
                    let r = std_rest(spec);
                    if !r.is_empty() {
                        required.insert(r.to_string());
                    }
                }
            }
        }
    }
    let user_references_io = seed.iter().any(|(path, module)| {
        if is_prelude_seed_path(path) {
            return false;
        }
        let mut own = RefScan::default();
        own.module(module);
        own.names.contains("IO")
    });
    let mut scanned: BTreeSet<String> = BTreeSet::new();
    loop {
        let mut changed = false;
        for target in &targets {
            if !required.contains(&target.rest) && target_always_kept(target, &scan, force_keep, user_references_io) {
                required.insert(target.rest.clone());
                changed = true;
            }
        }
        let pending: Vec<String> = required.difference(&scanned).cloned().collect();
        if pending.is_empty() && !changed {
            break;
        }
        for rest in pending {
            scanned.insert(rest.clone());
            if rest == "prelude" {
                continue;
            }
            if let Some(module) = load_std(&rest) {
                scan.module(&module);
                for (spec, _) in module_sources(&module.decls) {
                    if is_std_spec(spec) {
                        let r = std_rest(spec);
                        if !r.is_empty() && required.insert(r.to_string()) {
                            changed = true;
                        }
                    }
                }
            }
        }
    }
    targets
        .iter()
        .filter(|t| !t.keep && !required.contains(&t.rest))
        .map(|t| t.rest.clone())
        .collect()
}

fn strip_pruned_prelude_decls(module: &mut A::Module, pruned: &BTreeSet<String>) {
    if pruned.is_empty() {
        return;
    }
    let mut decls = module.decls.to_vec();
    decls.retain(|decl| match &decl.node {
        A::Decl::ExportFrom(d) => match &d.source {
            A::ImportSource::Module(source) => {
                !(is_std_spec(source) && pruned.contains(std_rest(source)))
            }
            _ => true,
        },
        A::Decl::Import(d) => match &d.source {
            A::ImportSource::Module(source) => {
                !(is_std_spec(source) && pruned.contains(std_rest(source)))
            }
            _ => true,
        },
        A::Decl::Class { name, .. } => {
            !(name.rsplit('.').next() == Some("IO") && pruned.contains("io"))
        }
        _ => true,
    });
    module.decls = Arc::from(decls);
}

fn take_decls(file: &mut ModuleFile) -> Vec<Arc<A::Spanned<A::Decl>>> {
    if let Some(module) = Arc::get_mut(&mut file.module) {
        let taken = std::mem::take(&mut module.decls);
        taken.to_vec()
    } else {
        let mut decls = Vec::with_capacity(file.module.decls.len());
        for decl in file.module.decls.iter() {
            if is_erasable_decl(&decl.node) {
                if matches!(&decl.node, A::Decl::ExportDefault(_)) {
                    decls.push(decl.clone());
                }
                continue;
            }
            decls.push(decl.clone());
        }
        decls
    }
}

fn take_inner_attrs(file: &mut ModuleFile) -> Arc<[A::Attr]> {
    if let Some(module) = Arc::get_mut(&mut file.module) {
        std::mem::take(&mut module.inner_attrs)
    } else {
        file.module.inner_attrs.clone()
    }
}

fn take_docs(file: &mut ModuleFile) -> Arc<str> {
    if let Some(module) = Arc::get_mut(&mut file.module) {
        std::mem::take(&mut module.docs)
    } else {
        file.module.docs.clone()
    }
}

fn take_warnings(file: &mut ModuleFile) -> Arc<[Diagnostic]> {
    if let Some(module) = Arc::get_mut(&mut file.module) {
        std::mem::take(&mut module.warnings)
    } else {
        file.module.warnings.clone()
    }
}

fn load_prelude_module() -> Result<Arc<A::Module>, Diagnostic> {
    let src = match selected_prelude() {
        Some((_, src)) => src,
        None => load_std_module_source("prelude")?,
    };
    parse_cached_one_at(Path::new(PRELUDE_SPEC), &src)
}

impl ModuleGraph {
    /// Merged module from an inline source string: parses the user code,
    /// pulls transitively imported `@std/*` modules plus the ambient
    /// prelude from the seeded global cache (downloading missing modules
    /// from the registry like any other dependency), and runs the same
    /// qualify-and-merge resolution as file-based builds. String-based
    /// entry points (`check_source`, `run_source`, playground) must use
    /// this instead of bare `parse_module`, otherwise prelude-backed
    /// lowering (Option/Result methods, `task.await()`, `Promise`)
    /// fails with `missing std.prelude.*`.
    pub fn from_source(src: &str) -> Result<A::Module, Diagnostic> {
        Ok(Self::from_source_graph(src)?.resolve_owned()?)
    }

    pub fn from_source_graph(src: &str) -> Result<ModuleGraph, Diagnostic> {
        Self::from_source_graph_with_keep(src, &BTreeSet::new())
    }

    pub fn from_source_graph_with_keep(
        src: &str,
        force_keep: &BTreeSet<String>,
    ) -> Result<ModuleGraph, Diagnostic> {
        let project = std_project_ctx()?;
        let (project_root, cfg) = match &project {
            Some((root, cfg)) => (Some(root.as_path()), Some(&**cfg)),
            None => (None, None),
        };
        prepare_prelude(project_root, cfg)?;
        let mut user = crate::parser::Parser::parse_module(src)?;
        if crate::data_import::has_data_imports(&user) {
            let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            let confinement = project_root.unwrap_or(cwd.as_path());
            let importer = cwd.join("main.rnx");
            crate::data_import::synthesize_data_imports(&mut user, &importer, Some(confinement))
                .map_err(|errs| {
                    errs.into_iter().next().unwrap_or_else(|| {
                        Diagnostic::new(Code::E108, "data import failed")
                    })
                })?;
        }
        let root = PathBuf::from("inline/main.rnx");
        let user_arc = Arc::new(user);
        let mut files = vec![ModuleFile { path: root.clone(), key: String::new(), kind: ModuleKind::Entry, module: Arc::clone(&user_arc) }];
        let mut file_paths: BTreeSet<PathBuf> = files.iter().map(|f| f.path.clone()).collect();
        let mut queue: Vec<String> = Vec::new();
        let mut queued: BTreeSet<String> = BTreeSet::new();
        for (spec, _) in module_sources(&user_arc.decls) {
            if is_std_spec(spec) {
                let rest = std_rest(spec);
                if !rest.is_empty() && !queued.contains(rest) {
                    queued.insert(rest.to_string());
                    queue.push(rest.to_string());
                }
            }
        }
        if !queued.contains("prelude") {
            queued.insert("prelude".to_string());
            queue.push("prelude".to_string());
        }
        let prelude_arc = load_prelude_module()?;
        let seed = vec![(root.clone(), Arc::clone(&user_arc))];
        let loader = |rest: &str| -> Option<Arc<A::Module>> {
            let src = if rest == "prelude" {
                match selected_prelude() {
                    Some((_, s)) => s,
                    None => load_std_module_source(rest).ok()?,
                }
            } else {
                load_std_module_source(rest).ok()?
            };
            parse_cached_one_at(Path::new(&format!("@std/{rest}")), &src).ok()
        };
        let pruned = compute_prelude_prune(&prelude_arc, &seed, &loader, force_keep);
        while let Some(name) = queue.pop() {
            queued.remove(&name);
            if name != "prelude" && pruned.contains(&name) {
                continue;
            }
            let path = PathBuf::from(format!("@std/{name}"));
            if file_paths.contains(&path) {
                continue;
            }
            let module = if name == "prelude" {
                let mut m = (*prelude_arc).clone();
                strip_pruned_prelude_decls(&mut m, &pruned);
                Arc::new(m)
            } else {
                let src = load_std_module_source(&name)?;
                parse_cached_one_at(Path::new(&format!("@std/{name}")), &src)?
            };
            for (spec, _) in module_sources(&module.decls) {
                if is_std_spec(spec) {
                    let rest = std_rest(spec);
                    if !rest.is_empty()
                        && !file_paths.contains(&PathBuf::from(format!("@std/{rest}")))
                        && !queued.contains(rest)
                    {
                        queued.insert(rest.to_string());
                        queue.push(rest.to_string());
                    }
                }
            }
            file_paths.insert(path.clone());
            files.push(ModuleFile {
                path,
                key: format!("std.{}", name.replace('/', ".")),
                kind: ModuleKind::Imported,
                module,
            });
        }
        Ok(ModuleGraph { root, files })
    }

    pub fn from_sources_graph(
        base: &Path,
        entry: &Path,
        sources: Vec<(PathBuf, String)>,
    ) -> Result<ModuleGraph, Diagnostic> {
        Self::from_sources_graph_with_keep(base, entry, sources, &BTreeSet::new())
    }

    pub fn from_sources_graph_with_keep(
        base: &Path,
        entry: &Path,
        sources: Vec<(PathBuf, String)>,
        force_keep: &BTreeSet<String>,
    ) -> Result<ModuleGraph, Diagnostic> {
        let mut modules = Vec::with_capacity(sources.len());
        for (path, src) in sources {
            let module = match parse_cached_at(&path, &src) {
                Ok(module) => module,
                Err(_) => {
                    return Err(crate::parser::Parser::parse_module(&src)
                        .err()
                        .unwrap_or_else(|| Diagnostic::new(Code::E108, "parse failed")));
                }
            };
            modules.push((path, module));
        }
        Self::from_arc_parsed_graph_with_keep(base, entry, modules, force_keep)
    }

    pub fn from_parsed_graph(
        base: &Path,
        entry: &Path,
        modules: Vec<(PathBuf, A::Module)>,
    ) -> Result<ModuleGraph, Diagnostic> {
        Self::from_parsed_graph_with_keep(base, entry, modules, &BTreeSet::new())
    }

    pub fn from_parsed_graph_with_keep(
        base: &Path,
        entry: &Path,
        modules: Vec<(PathBuf, A::Module)>,
        force_keep: &BTreeSet<String>,
    ) -> Result<ModuleGraph, Diagnostic> {
        let modules: Vec<(PathBuf, Arc<A::Module>)> =
            modules.into_iter().map(|(path, module)| (path, Arc::new(module))).collect();
        Self::from_arc_parsed_graph_with_keep(base, entry, modules, force_keep)
    }

    fn from_arc_parsed_graph_with_keep(
        base: &Path,
        entry: &Path,
        modules: Vec<(PathBuf, Arc<A::Module>)>,
        force_keep: &BTreeSet<String>,
    ) -> Result<ModuleGraph, Diagnostic> {
        let mut provided: BTreeMap<PathBuf, Arc<A::Module>> = BTreeMap::new();
        for (path, module) in modules {
            provided.entry(path).or_insert(module);
        }
        if !provided.contains_key(entry) {
            return Err(Diagnostic::new(
                Code::E108,
                format!("entry module `{}` was not provided", entry.display()),
            ));
        }
        let entry_ctx = package_ctx_of(entry)?;
        let want_prelude = if cfg!(target_arch = "wasm32") {
            crate::stdvfs::std_source("prelude").is_some()
        } else {
            true
        };
        if want_prelude {
            let (entry_root, cfg) = match &entry_ctx {
                Some((r, cfg)) => (Some(r.as_path()), Some(&**cfg)),
                None => (None, None),
            };
            prepare_prelude(entry_root, cfg)?;
        }
        let entry_root = entry_ctx.map(|(r, _)| r);
        let backend = MemoryBackend { provided };
        let mut order: Vec<ModuleFile> = Vec::new();
        let mut state: BTreeMap<PathBuf, u8> = BTreeMap::new();
        let mut stack: Vec<PathBuf> = Vec::new();
        if let Some(r) = entry_root.clone() {
            stack.push(r);
        }
        let mut parse_errors: Vec<Diagnostic> = Vec::new();
        let mut edge_log: Vec<LoggedEdge> = Vec::new();
        visit_impl(
            entry,
            base,
            entry,
            entry_root.as_ref(),
            &mut state,
            &mut order,
            &mut stack,
            &mut parse_errors,
            &mut edge_log,
            &backend,
            None,
        )?;
        if want_prelude {
            let prelude = selected_prelude()
                .map(|(spec, _)| prelude_virtual_path(&spec))
                .unwrap_or_else(|| PathBuf::from(PRELUDE_SPEC));
            let pruned = if parse_errors.is_empty() {
                match load_prelude_module() {
                    Ok(prelude_module) => {
                        let seed: Vec<(PathBuf, Arc<A::Module>)> = order
                            .iter()
                            .map(|f| (f.path.clone(), Arc::clone(&f.module)))
                            .collect();
                        let loader = |rest: &str| -> Option<Arc<A::Module>> {
                            match backend.load(Path::new(&format!("@std/{rest}"))) {
                                LoadResult::Ready(m) => Some(m),
                                _ => None,
                            }
                        };
                        compute_prelude_prune(&prelude_module, &seed, &loader, force_keep)
                    }
                    Err(_) => BTreeSet::new(),
                }
            } else {
                BTreeSet::new()
            };
            visit_impl(
                &prelude,
                base,
                entry,
                entry_root.as_ref(),
                &mut state,
                &mut order,
                &mut stack,
                &mut parse_errors,
                &mut edge_log,
                &backend,
                Some((prelude.as_path(), &pruned)),
            )?;
        }
        if parse_errors.is_empty() {
            Ok(ModuleGraph { root: entry.to_path_buf(), files: order })
        } else {
            Err(parse_errors.remove(0))
        }
    }

    fn syntactic_relative_target(&self, from: &Path, source: &str) -> Option<PathBuf> {
        if !source.starts_with('.') {
            return None;
        }
        let candidates = relative_candidates(from, source);
        for cand in &candidates {
            if let Some(f) = self.files.iter().find(|f| &f.path == cand) {
                return Some(f.path.clone());
            }
        }
        for cand in &candidates {
            if let Some(f) = self.files.iter().find(|f| normalize_lexical(&f.path) == *cand) {
                return Some(f.path.clone());
            }
        }
        None
    }

    fn resolve_in_graph(&self, from: &Path, source: &str) -> Result<PathBuf, Diagnostic> {
        if let Some(hit) = self.syntactic_relative_target(from, source) {
            return Ok(hit);
        }
        resolve_source(from, Path::new("."), source)
    }

    pub fn build(root: &Path) -> Result<ModuleGraph, Diagnostic> {        ModuleGraph::build_with_extra(root, &[])
    }

    pub fn build_with_extra(root: &Path, extra: &[PathBuf]) -> Result<ModuleGraph, Diagnostic> {
        Self::build_collecting_extra(root, extra).map_err(|mut v| v.remove(0))
    }

    pub fn build_collecting(root: &Path) -> Result<ModuleGraph, Vec<Diagnostic>> {
        Self::build_collecting_extra(root, &[])
    }

    pub fn build_collecting_extra(
        root: &Path,
        extra: &[PathBuf],
    ) -> Result<ModuleGraph, Vec<Diagnostic>> {
        Self::build_collecting_extra_with_keep(root, extra, &BTreeSet::new())
    }

    pub fn build_collecting_extra_with_keep(
        root: &Path,
        extra: &[PathBuf],
        force_keep: &BTreeSet<String>,
    ) -> Result<ModuleGraph, Vec<Diagnostic>> {
        Self::build_collecting_extra_inner(root, extra, false, force_keep)
    }

    pub fn build_collecting_reuse_deps(
        root: &Path,
    ) -> Result<ModuleGraph, Vec<Diagnostic>> {
        Self::build_collecting_extra_inner(root, &[], true, &BTreeSet::new())
    }

    fn build_collecting_extra_inner(
        root: &Path,
        extra: &[PathBuf],
        reuse_deps: bool,
        force_keep: &BTreeSet<String>,
    ) -> Result<ModuleGraph, Vec<Diagnostic>> {
        let trace = std::env::var_os("RNX_DEV_TRACE").is_some();
        let mut step = trace.then(std::time::Instant::now);
        let root = canonical(root).map_err(|e| vec![e])?;
        let base = root.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
        let entry_ctx = package_ctx_of(&root).map_err(|e| vec![e])?;
        if let Some((r, cfg)) = &entry_ctx {
            crate::patch::apply(r, cfg).map_err(|e| vec![e])?;
        }
        trace_step(&mut step, "graph setup");
        let want_prelude = if cfg!(target_arch = "wasm32") {
            crate::stdvfs::std_source("prelude").is_some()
        } else {
            true
        };
        if want_prelude {
            let (entry_root, cfg) = match &entry_ctx {
                Some((r, cfg)) => (Some(r.as_path()), Some(&**cfg)),
                None => (None, None),
            };
            prepare_prelude(entry_root, cfg).map_err(|e| vec![e])?;
        }
        trace_step(&mut step, "graph prelude");
        let entry_root = entry_ctx.map(|(r, _)| r);
        let mut order: Vec<ModuleFile> = Vec::new();
        let mut state: BTreeMap<PathBuf, u8> = BTreeMap::new();
        let mut stack: Vec<PathBuf> = Vec::new();
        if let Some(r) = entry_root.clone() {
            stack.push(r);
        }
        let mut parse_errors: Vec<Diagnostic> = Vec::new();
        let dep_gen = if reuse_deps {
            crate::depcache::reuse_build()
        } else {
            crate::depcache::begin_build()
        };
        let mut edge_log: Vec<LoggedEdge> = Vec::new();
        if !reuse_deps
            && let Some(build_gen) = dep_gen
        {
            dep_restore_for_entry(entry_root.as_ref(), build_gen);
        }
        trace_step(&mut step, "graph deps");
        visit(
            &root,
            &base,
            &root,
            entry_root.as_ref(),
            &mut state,
            &mut order,
            &mut stack,
            &mut parse_errors,
            &mut edge_log,
            None,
        )
        .map_err(|e| vec![e])?;
        trace_step(&mut step, "graph visit entry");
        let mut extras: Vec<PathBuf> = Vec::new();
        for e in extra {
            match canonical(e) {
                Ok(c) => extras.push(c),
                Err(_) => {
                    parse_errors.push(Diagnostic::new(
                        Code::E108,
                        format!("cannot read `{}`", e.display()),
                    ));
                }
            }
        }
        extras.sort();
        extras.dedup();
        for e in extras {
            visit(
                &e,
                &base,
                &root,
                entry_root.as_ref(),
                &mut state,
                &mut order,
                &mut stack,
                &mut parse_errors,
                &mut edge_log,
                None,
            )
            .map_err(|e| vec![e])?;
        }
        if want_prelude {
            let prelude = selected_prelude()
                .map(|(spec, _)| prelude_virtual_path(&spec))
                .unwrap_or_else(|| PathBuf::from(PRELUDE_SPEC));
            let pruned = if parse_errors.is_empty() {
                match load_prelude_module() {
                    Ok(prelude_module) => {
                        let seed: Vec<(PathBuf, Arc<A::Module>)> = order
                            .iter()
                            .map(|f| (f.path.clone(), Arc::clone(&f.module)))
                            .collect();
                        let loader = |rest: &str| -> Option<Arc<A::Module>> {
                            match LiveBackend.load(Path::new(&format!("@std/{rest}"))) {
                                LoadResult::Ready(m) => Some(m),
                                _ => None,
                            }
                        };
                        compute_prelude_prune(&prelude_module, &seed, &loader, force_keep)
                    }
                    Err(_) => BTreeSet::new(),
                }
            } else {
                BTreeSet::new()
            };
            visit(
                &prelude,
                &base,
                &root,
                entry_root.as_ref(),
                &mut state,
                &mut order,
                &mut stack,
                &mut parse_errors,
                &mut edge_log,
                Some((prelude.as_path(), &pruned)),
            )
            .map_err(|e| vec![e])?;
        }
        trace_step(&mut step, "graph visit prelude");
        if parse_errors.is_empty() {
            if !reuse_deps && dep_gen.is_some() {
                dep_populate_for_entry(entry_root.as_ref(), &edge_log);
            }
            Ok(ModuleGraph { root, files: order })
        } else {
            Err(parse_errors)
        }
    }

    pub fn build_collecting_parallel(root: &Path, jobs: usize) -> Result<ModuleGraph, Vec<Diagnostic>> {
        Self::build_collecting_parallel_with_keep(root, jobs, &BTreeSet::new())
    }

    pub fn build_collecting_parallel_with_keep(
        root: &Path,
        jobs: usize,
        force_keep: &BTreeSet<String>,
    ) -> Result<ModuleGraph, Vec<Diagnostic>> {
        Self::build_collecting_extra_parallel_with_keep(root, &[], jobs, force_keep)
    }

    pub fn build_collecting_extra_parallel(
        root: &Path,
        extra: &[PathBuf],
        jobs: usize,
    ) -> Result<ModuleGraph, Vec<Diagnostic>> {
        Self::build_collecting_extra_parallel_with_keep(root, extra, jobs, &BTreeSet::new())
    }

    pub fn build_collecting_extra_parallel_with_keep(
        root: &Path,
        extra: &[PathBuf],
        jobs: usize,
        force_keep: &BTreeSet<String>,
    ) -> Result<ModuleGraph, Vec<Diagnostic>> {
        if jobs <= 1 {
            return Self::build_collecting_extra_with_keep(root, extra, force_keep);
        }
        let pool = match rayon::ThreadPoolBuilder::new().num_threads(jobs).build() {
            Ok(pool) => Some(pool),
            Err(_) => None,
        };
        let root = canonical(root).map_err(|e| vec![e])?;
        let base = root.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
        let entry_ctx = package_ctx_of(&root).map_err(|e| vec![e])?;
        if let Some((r, cfg)) = &entry_ctx {
            crate::patch::apply(r, cfg).map_err(|e| vec![e])?;
        }
        let want_prelude = if cfg!(target_arch = "wasm32") {
            crate::stdvfs::std_source("prelude").is_some()
        } else {
            true
        };
        if want_prelude {
            let (entry_root, cfg) = match &entry_ctx {
                Some((r, cfg)) => (Some(r.as_path()), Some(&**cfg)),
                None => (None, None),
            };
            prepare_prelude(entry_root, cfg).map_err(|e| vec![e])?;
        }
        let entry_root = entry_ctx.map(|(r, _)| r);
        let dep_gen = crate::depcache::begin_build();
        if let Some(build_gen) = dep_gen {
            dep_restore_for_entry(entry_root.as_ref(), build_gen);
        }
        let overlay_base = snapshot_overlay();
        let extra_canon: Vec<(PathBuf, Result<PathBuf, Diagnostic>)> = extra
            .iter()
            .map(|e| {
                (
                    e.clone(),
                    canonical(e).map_err(|_| {
                        Diagnostic::new(Code::E108, format!("cannot read `{}`", e.display()))
                    }),
                )
            })
            .collect();
        let mut discover = Discover::new(pool.as_ref(), overlay_base);
        discover.run(vec![root.clone()]);
        if !discover.clash {
            let mut seeds: Vec<PathBuf> = extra_canon
                .iter()
                .filter_map(|(_, r)| r.as_ref().ok().cloned())
                .collect();
            seeds.sort();
            seeds.dedup();
            seeds.retain(|p| !discover.visited.contains(p));
            if !seeds.is_empty() {
                discover.run(seeds);
            }
        }
        let prelude = selected_prelude()
            .map(|(spec, _)| prelude_virtual_path(&spec))
            .unwrap_or_else(|| PathBuf::from(PRELUDE_SPEC));
        let mut prune: Option<(PathBuf, BTreeSet<String>)> = None;
        if !discover.clash && want_prelude && !discover.visited.contains(&prelude) {
            let pruned = match load_prelude_module() {
                Ok(prelude_module) => {
                    let seed: Vec<(PathBuf, Arc<A::Module>)> = discover
                        .files
                        .iter()
                        .filter_map(|(path, cached)| match &cached.load {
                            LoadResult::Ready(m) => Some((path.clone(), Arc::clone(m))),
                            _ => None,
                        })
                        .collect();
                    let loader = |rest: &str| -> Option<Arc<A::Module>> {
                        match LiveBackend.load(Path::new(&format!("@std/{rest}"))) {
                            LoadResult::Ready(m) => Some(m),
                            _ => None,
                        }
                    };
                    compute_prelude_prune(&prelude_module, &seed, &loader, force_keep)
                }
                Err(_) => BTreeSet::new(),
            };
            discover.prune_from = Some(prelude.clone());
            discover.prune_rests = pruned.clone();
            prune = Some((prelude.clone(), pruned));
            discover.run(vec![prelude]);
        }
        if discover.clash {
            restore_overlay(&discover.overlay_base);
            assemble_graph(
                &root,
                &base,
                entry_root,
                &extra_canon,
                want_prelude,
                &LiveBackend,
                dep_gen,
                None,
            )
        } else {
            let backend = ReplayBackend {
                files: std::cell::RefCell::new(std::mem::take(&mut discover.files)),
            };
            assemble_graph(
                &root,
                &base,
                entry_root,
                &extra_canon,
                want_prelude,
                &backend,
                dep_gen,
                prune.as_ref(),
            )
        }
    }

    pub fn resolve(&self) -> Result<A::Module, Diagnostic> {
        let graph = ModuleGraph {
            root: self.root.clone(),
            files: self
                .files
                .iter()
                .map(|f| ModuleFile {
                    path: f.path.clone(),
                    key: f.key.clone(),
                    kind: f.kind,
                    module: Arc::clone(&f.module),
                })
                .collect(),
        };
        graph.resolve_owned()
    }

    pub fn resolve_owned(mut self) -> Result<A::Module, Diagnostic> {
        for f in &self.files {
            if f.kind != ModuleKind::Imported || is_virtual(&f.path) {
                continue;
            }
            for decl in f.module.decls.iter() {
                if let A::Decl::Stmt(_) = &decl.node {
                    return Err(Diagnostic::new(
                        Code::E112,
                        "top-level imperative statements and top-level 'await' are only permitted in the root entrypoint file",
                    )
                    .with_span(decl.span)
                    .with_file(f.path.clone())
                    .with_hint("move execution logic into a function or class method"));
                }
            }
        }
        let base = self.root.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
        let explicit_std_collections = self.reachable_packages(&base).contains("@std/collections");
        let prelude_graph = self.check_prelude_graph(&base);
        let index: BTreeMap<PathBuf, usize> =
            self.files.iter().enumerate().map(|(i, f)| (f.path.clone(), i)).collect();
        let mut exports = self.export_tables(&base, &index)?;
        let prelude_idx = prelude_index(&self.files);
        let mut merged: Vec<Arc<A::Spanned<A::Decl>>> = Vec::new();
        let mut root_attrs: Arc<[A::Attr]> = Arc::from(Vec::new());
        let mut all_ns: BTreeMap<String, (String, String)> = BTreeMap::new();
        let mut seen_keys: BTreeSet<String> = BTreeSet::new();
        for i in 0..self.files.len() {
            if self.files[i].path == self.root {
                root_attrs = take_inner_attrs(&mut self.files[i]);
            }
            let duplicate_file = !seen_keys.insert(self.files[i].key.clone());
            let (own, aliases, namespaces, macros, data_bindings) =
                self.file_scope(i, &mut exports, &index, &base, prelude_idx)?;
            let mut rw = Rewriter {
                own: &own,
                aliases: &aliases,
                namespaces: &namespaces,
                macros: &macros,
                data: &data_bindings,
                locals: Vec::new(),
            };
            for (alias, key) in &namespaces {
                if key.is_empty() {
                    continue;
                }
                all_ns.entry(ns_class_name(alias, key)).or_insert((alias.to_string(), key.clone()));
            }
            if duplicate_file {
                continue;
            }
            let decls = take_decls(&mut self.files[i]);
            for mut decl in decls {
                if is_erasable_decl(&decl.node) {
                    let decl = Arc::try_unwrap(decl).unwrap_or_else(|a| (*a).clone());
                    if let A::Decl::ExportDefault(d) = decl.node {
                        let span = decl.span;
                        merged.push(Arc::new(A::sp(
                            A::Decl::Const {
                                access: A::Access::Internal,
                                name: "__default_export".into(),
                                ty: None,
                                value: d.expr,
                                docs: A::empty_docs(),
                            },
                            span,
                        )));
                    }
                    continue;
                }
                let decl_mut = Arc::make_mut(&mut decl);
                rename_decl(&mut decl_mut.node, &own);
                rw.decl(&mut decl_mut.node);
                merged.push(decl);
            }
        }
        prelude_graph?;
        for synth in all_ns.keys() {
            merged.push(Arc::new(A::sp(
                A::Decl::Class {
                    access: A::Access::Internal,
                    name: synth.as_str().into(),
                    type_params: Vec::new(),
                    extends: None,
                    with: Vec::new(),
                    members: Vec::new(),
                    attrs: Vec::new(),
                    docs: A::empty_docs(),
                },
                diagnostics::Span { start: 0, end: 0 },
            )));
        }
        let mut docs = Vec::new();
        let mut warnings = Vec::new();
        for f in &mut self.files {
            if is_virtual(&f.path) {
                continue;
            }
            let file_docs = take_docs(f);
            if !file_docs.is_empty() {
                docs.push(file_docs);
            }
            let mut w = take_warnings(f).to_vec();
            diagnostics::tag_new(&mut w, 0, Some(f.path.clone()));
            warnings.extend(w);
        }
        docs.sort();
        docs.dedup();
        crate::fetch::warn_local_overrides();
        Ok(A::Module {
            inner_attrs: root_attrs,
            decls: Arc::from(merged),
            docs: Arc::from(docs.iter().map(|d| &**d).collect::<Vec<&str>>().join("\n\n")),
            warnings: Arc::from(warnings),
            explicit_std_collections,
        })
    }

    fn export_tables(
        &self,
        _base: &Path,
        index: &BTreeMap<PathBuf, usize>,
    ) -> Result<Vec<BTreeMap<Arc<str>, ExportEntry>>, Diagnostic> {
        let mut exports: Vec<BTreeMap<Arc<str>, ExportEntry>> = Vec::new();
        for f in &self.files {
            let mut table = BTreeMap::new();
            for decl in f.module.decls.iter() {
                match &decl.node {
                    A::Decl::Fn(d) => {
                        let mangled = mangle(export_key(&f.key), &d.name);
                        table.insert(
                            d.name.clone(),
                            ExportEntry {
                                mangled,
                                private: d.access == A::Access::Private,
                                is_macro: d.is_macro,
                            },
                        );
                    }
                    A::Decl::Class { access, name, .. }
                    | A::Decl::Struct { access, name, .. }
                    | A::Decl::Enum { access, name, .. }
                    | A::Decl::Interface { access, name, .. }
                    | A::Decl::Record { access, name, .. } => {
                        let mangled = mangle(export_key(&f.key), name);
                        table.insert(
                            name.clone(),
                            ExportEntry {
                                mangled,
                                private: *access == A::Access::Private,
                                is_macro: false,
                            },
                        );
                    }
                    A::Decl::Const { access, name, .. } => {
                        let mangled = mangle(export_key(&f.key), name);
                        table.insert(
                            name.clone(),
                            ExportEntry {
                                mangled,
                                private: *access == A::Access::Private,
                                is_macro: false,
                            },
                        );
                    }
                    A::Decl::Import(d) => {
                        if let A::ImportSource::Native(_) = d.source {
                            for local in native_import_locals_arc(&d.clause) {
                                table.insert(
                                    local.clone(),
                                    ExportEntry {
                                        mangled: local.to_string(),
                                        private: false,
                                        is_macro: false,
                                    },
                                );
                            }
                        }
                    }
                    A::Decl::ExportFrom(d) => {
                        if let A::ImportSource::Native(_) = d.source
                            && let A::ExportClause::Native(sigs) = &d.clause
                        {
                            for local in native_local_names_arc(sigs) {
                                table.insert(
                                    local.clone(),
                                    ExportEntry {
                                        mangled: local.to_string(),
                                        private: false,
                                        is_macro: false,
                                    },
                                );
                            }
                        }
                    }
                    _ => {}
                }
            }
            exports.push(table);
        }
        for (i, f) in self.files.iter().enumerate() {
            let mut reexp: BTreeMap<Arc<str>, ExportEntry> = BTreeMap::new();
            for decl in f.module.decls.iter() {
                match &decl.node {
                    A::Decl::ExportFrom(d) => {
                        if let A::ImportSource::Module(source) = &d.source {
                            let target = self.resolve_in_graph(&f.path, source)
                                .map_err(|mut e: Diagnostic| {
                                    e.span = Some(d.source_span);
                                    if e.file.is_none() {
                                        e.file = Some(f.path.clone());
                                    }
                                    e
                                })?;
                            let ti = *index.get(&target).ok_or_else(|| {
                                Diagnostic::new(Code::E108, format!("unknown module `{source}`"))
                                    .with_span(d.source_span)
                                    .with_file(f.path.clone())
                            })?;
                            match &d.clause {
                                A::ExportClause::Named(specs) => {
                                    for spec in specs {
                                        let entry =
                                            exports[ti].get(&*spec.name).ok_or_else(|| {
                                                Diagnostic::new(
                                                    Code::E108,
                                                    format!(
                                                        "`{}` is not exported by `{source}`",
                                                        spec.name
                                                    ),
                                                )
                                                .with_span(d.source_span)
                                                .with_file(f.path.clone())
                                            })?;
                                        if entry.private {
                                            return Err(Diagnostic::new(
                                                Code::E203,
                                                format!("`{}` is private in `{source}`", spec.name),
                                            )
                                            .with_span(d.source_span)
                                            .with_file(f.path.clone()));
                                        }
                                        reexp.insert(
                                            spec.alias.clone().unwrap_or_else(|| spec.name.clone()),
                                            ExportEntry {
                                                mangled: entry.mangled.clone(),
                                                private: false,
                                                is_macro: entry.is_macro,
                                            },
                                        );
                                    }
                                }
                                A::ExportClause::All { alias } => {
                                    if let Some(ns) = alias {
                                        reexp.insert(
                                            ns.clone(),
                                            ExportEntry {
                                                mangled: self.files[ti].key.clone(),
                                                private: false,
                                                is_macro: false,
                                            },
                                        );
                                    } else {
                                        for (plain, entry) in &exports[ti] {
                                            if !entry.private {
                                                reexp.insert(
                                                    plain.clone(),
                                                    ExportEntry {
                                                        mangled: entry.mangled.clone(),
                                                        private: false,
                                                        is_macro: entry.is_macro,
                                                    },
                                                );
                                            }
                                        }
                                    }
                                }
                                A::ExportClause::Native(_) => {}
                            }
                        }
                    }
                    A::Decl::ExportList(specs) => {
                        for spec in specs {
                            let entry = exports[i].get(&*spec.name).cloned().or_else(|| {
                                reexp.get(&*spec.name).cloned()
                            }).ok_or_else(|| {
                                Diagnostic::new(
                                    Code::E108,
                                    format!("`{}` is not defined in this module", spec.name),
                                )
                                .with_span(decl.span)
                                .with_file(f.path.clone())
                            })?;
                            reexp.insert(
                                spec.alias.clone().unwrap_or_else(|| spec.name.clone()),
                                ExportEntry {
                                    mangled: entry.mangled,
                                    private: false,
                                    is_macro: entry.is_macro,
                                },
                            );
                        }
                    }
                    A::Decl::ExportDefault(_) => {
                        reexp.insert(
                            Arc::from("default"),
                            ExportEntry {
                                mangled: "__default_export".to_string(),
                                private: false,
                                is_macro: false,
                            },
                        );
                    }
                    _ => {}
                }
            }
            exports[i].extend(reexp);
        }
        Ok(exports)
    }

    fn package_edges(&self, _base: &Path) -> BTreeMap<String, BTreeSet<String>> {
        let mut edges: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for f in &self.files {
            let from = package_label(&f.path);
            for decl in f.module.decls.iter() {
                let source = match &decl.node {
                    A::Decl::Import(d) => match &d.source {
                        A::ImportSource::Module(source) => source,
                        _ => continue,
                    },
                    A::Decl::ExportFrom(d) => match &d.source {
                        A::ImportSource::Module(source) => source,
                        _ => continue,
                    },
                    _ => continue,
                };
                let to = if is_std_spec(source) {
                    let rest = std_rest(source);
                    match rest.split('/').next() {
                        Some(top) if !top.is_empty() => format!("@std/{top}"),
                        _ => continue,
                    }
                } else if source.starts_with('.') {
                    match self.resolve_in_graph(&f.path, source) {
                        Ok(target) => package_label(&target),
                        Err(_) => continue,
                    }
                } else {
                    source.clone()
                };
                if to.is_empty() {
                    continue;
                }
                edges.entry(from.clone()).or_default().insert(to);
            }
        }
        edges
    }

    fn reachable_packages(&self, base: &Path) -> BTreeSet<String> {
        let edges = self.package_edges(base);
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut queue: VecDeque<String> = VecDeque::new();
        let root = package_label(&self.root);
        seen.insert(root.clone());
        queue.push_back(root);
        while let Some(pkg) = queue.pop_front() {
            // The prelude is implicit for every unit. Its own re-exports
            // must not make a package look explicitly imported.
            if pkg == PRELUDE_SPEC {
                continue;
            }
            let Some(deps) = edges.get(&pkg) else {
                continue;
            };
            for dep in deps {
                if seen.insert(dep.clone()) {
                    queue.push_back(dep.clone());
                }
            }
        }
        seen
    }

    fn check_prelude_graph(&self, base: &Path) -> Result<(), Diagnostic> {
        let Some(root_idx) = prelude_index(&self.files) else {
            return Ok(());
        };
        let root = package_label(&self.files[root_idx].path);
        let edges = self.package_edges(base);
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut parent: BTreeMap<String, String> = BTreeMap::new();
        let mut queue: VecDeque<String> = VecDeque::new();
        seen.insert(root.clone());
        queue.push_back(root.clone());
        while let Some(pkg) = queue.pop_front() {
            let Some(deps) = edges.get(&pkg) else {
                continue;
            };
            for dep in deps {
                if dep == PRELUDE_SPEC && pkg != root {
                    let mut chain: Vec<String> = vec![pkg.clone()];
                    let mut cursor = pkg.clone();
                    while let Some(prev) = parent.get(&cursor) {
                        chain.push(prev.clone());
                        cursor = prev.clone();
                    }
                    chain.reverse();
                    chain.push(PRELUDE_SPEC.to_string());
                    let text = chain.join(" -> ");
                    return Err(Diagnostic::new(
                        Code::E108,
                        format!("prelude graph cycle: {text}"),
                    )
                    .with_hint(
                        "remove the explicit `@std/prelude` import from packages the prelude re-exports",
                    ));
                }
                if seen.insert(dep.clone()) {
                    parent.insert(dep.clone(), pkg.clone());
                    queue.push_back(dep.clone());
                }
            }
        }
        Ok(())
    }

    fn file_scope(
        &self,
        idx: usize,
        exports: &mut Vec<BTreeMap<Arc<str>, ExportEntry>>,
        index: &BTreeMap<PathBuf, usize>,
        _base: &Path,
        prelude_idx: Option<usize>,
    ) -> Result<
        (
            BTreeMap<Arc<str>, String>,
            BTreeMap<Arc<str>, String>,
            BTreeMap<Arc<str>, String>,
            BTreeMap<Arc<str>, String>,
            BTreeMap<Arc<str>, String>,
        ),
        Diagnostic,
    > {
        let f = &self.files[idx];
        let mut own: BTreeMap<Arc<str>, String> = BTreeMap::new();
        for (plain, entry) in &exports[idx] {
            // Identity entries included: a file's own declarations
            // shadow prelude aliases of the same name in the Rewriter.
            own.insert(plain.clone(), entry.mangled.clone());
        }
        let mut aliases: BTreeMap<Arc<str>, String> = BTreeMap::new();
        let mut namespaces: BTreeMap<Arc<str>, String> = BTreeMap::new();
        // Call macros are a separate namespace: they answer `name!` only and
        // never take part in ordinary value resolution.
        let mut macros: BTreeMap<Arc<str>, String> = BTreeMap::new();
        for (plain, entry) in &exports[idx] {
            if entry.is_macro {
                macros.insert(plain.clone(), entry.mangled.clone());
            }
        }
        let mut data_bindings: BTreeMap<Arc<str>, String> = BTreeMap::new();
        for decl in f.module.decls.iter() {
            let A::Decl::Fn(d) = &decl.node else { continue };
            let Some(binding) = d.name.strip_prefix(crate::data_import::HOLDER_PREFIX) else {
                continue;
            };
            if let Some(entry) = exports[idx].get(&*d.name) {
                data_bindings.insert(Arc::from(binding), entry.mangled.clone());
                own.entry(Arc::from(binding)).or_insert_with(|| entry.mangled.clone());
            }
        }
        for decl in f.module.decls.iter() {
            let import = match &decl.node {
                A::Decl::Import(d) => d,
                _ => continue,
            };
            let named: Vec<A::ImportSpecifier> = match &import.clause {
                A::ImportClause::Named(specs) => specs.clone(),
                A::ImportClause::DefaultAndNamed(_, specs) => specs.clone(),
                A::ImportClause::Default(d) => {
                    let nskey = match &import.source {
                        A::ImportSource::Module(source) => {
                            let target = self.resolve_in_graph(&f.path, source)
                                .map_err(|mut e: Diagnostic| {
                                    e.span = Some(import.source_span);
                                    if e.file.is_none() {
                                        e.file = Some(f.path.clone());
                                    }
                                    e
                                })?;
                            index.get(&target).map(|ti| self.files[*ti].key.clone()).unwrap_or_default()
                        }
                        A::ImportSource::Native(_) => String::new(),
                A::ImportSource::Runtime(_) => String::new(),
                A::ImportSource::Json(_) | A::ImportSource::Toml(_) => String::new(),
                A::ImportSource::Rust(_) => String::new(),
                    };
                    namespaces.entry(d.clone()).or_insert(nskey);
                    continue;
                }
                A::ImportClause::Namespace(ns) => {
                    if let A::ImportSource::Module(source) = &import.source {
                        let target = self.resolve_in_graph(&f.path, source)
                            .map_err(|mut e: Diagnostic| {
                                e.span = Some(import.source_span);
                                if e.file.is_none() {
                                    e.file = Some(f.path.clone());
                                }
                                e
                            })?;
                        let ti = *index.get(&target).ok_or_else(|| {
                            Diagnostic::new(Code::E108, format!("unknown module `{source}`"))
                                .with_span(import.source_span)
                                .with_file(f.path.clone())
                        })?;
                        namespaces.entry(ns.clone()).or_insert_with(|| self.files[ti].key.clone());
                    }
                    continue;
                }
                A::ImportClause::Star => {
                    if let A::ImportSource::Module(source) = &import.source {
                        let target = self.resolve_in_graph(&f.path, source)
                            .map_err(|mut e: Diagnostic| {
                                e.span = Some(import.source_span);
                                if e.file.is_none() {
                                    e.file = Some(f.path.clone());
                                }
                                e
                            })?;
                        let ti = *index.get(&target).ok_or_else(|| {
                            Diagnostic::new(Code::E108, format!("unknown module `{source}`"))
                                .with_span(import.source_span)
                                .with_file(f.path.clone())
                        })?;
                        for (plain, entry) in &exports[ti] {
                            if entry.private {
                                continue;
                            }
                            if entry.is_macro {
                                macros.entry(plain.clone()).or_insert_with(|| entry.mangled.clone());
                            } else {
                                aliases.entry(plain.clone()).or_insert_with(|| entry.mangled.clone());
                            }
                        }
                    }
                    continue;
                }
                A::ImportClause::SideEffect => continue,
            };
            match &import.source {
                A::ImportSource::Native(_) => {
                    for spec in &named {
                        let local = import_local_name_arc(spec);
                        aliases.entry(local.clone()).or_insert_with(|| local.to_string());
                        if spec.is_export {
                            exports[idx].insert(
                                local.clone(),
                                ExportEntry {
                                    mangled: local.to_string(),
                                    private: false,
                                    is_macro: false,
                                },
                            );
                            own.insert(local.clone(), local.to_string());
                        }
                    }
                    continue;
                }
                A::ImportSource::Runtime(_) => {
                    for spec in &named {
                        let local = import_local_name_arc(spec);
                        aliases.entry(local.clone()).or_insert_with(|| local.to_string());
                    }
                    continue;
                }
                A::ImportSource::Rust(_) => {
                    for spec in &named {
                        let local = import_local_name_arc(spec);
                        aliases.entry(local.clone()).or_insert_with(|| local.to_string());
                        if spec.is_export {
                            exports[idx].insert(
                                local.clone(),
                                ExportEntry {
                                    mangled: local.to_string(),
                                    private: false,
                                    is_macro: false,
                                },
                            );
                            own.insert(local.clone(), local.to_string());
                        }
                    }
                    continue;
                }
                A::ImportSource::Json(_) | A::ImportSource::Toml(_) => {
                    return Err(Diagnostic::new(
                        Code::E108,
                        "data imports bind exactly one default name",
                    )
                    .with_span(import.source_span)
                    .with_file(f.path.clone())
                    .with_hint("use `import settings from json \"./settings.json\"`"));
                }
                A::ImportSource::Module(source) => {
                    let target = self.resolve_in_graph(&f.path, source)
                        .map_err(|mut e: Diagnostic| {
                            e.span = Some(import.source_span);
                            if e.file.is_none() {
                                e.file = Some(f.path.clone());
                            }
                            e
                        })?;
                    let ti = *index.get(&target).ok_or_else(|| {
                        Diagnostic::new(Code::E108, format!("unknown module `{source}`"))
                            .with_span(import.source_span)
                            .with_file(f.path.clone())
                    })?;
                    if let A::ImportClause::DefaultAndNamed(d, _) = &import.clause {
                        namespaces.entry(d.clone()).or_insert_with(|| self.files[ti].key.clone());
                    }
                    for spec in &named {
                        if spec.native_fn.is_some() {
                            return Err(Diagnostic::new(
                                Code::E108,
                                "type annotations are forbidden on module imports; use `from native` for foreign C ABI or `from runtime` for runtime internals",
                            )
                            .with_span(import.source_span)
                            .with_file(f.path.clone()));
                        }
                        let entry = exports[ti].get(&*spec.name).cloned().ok_or_else(|| {
                            Diagnostic::new(Code::E108, format!("`{}` is not exported by `{source}`", spec.name))
                                .with_span(import.source_span)
                                .with_file(f.path.clone())
                        })?;
                        if entry.private {
                            return Err(Diagnostic::new(
                                Code::E203,
                                format!("`{}` is private in `{source}`", spec.name),
                            )
                            .with_span(import.source_span)
                            .with_file(f.path.clone()));
                        }
                        let local = import_local_name_arc(spec);
                        if entry.is_macro {
                            macros.entry(local.clone()).or_insert_with(|| entry.mangled.clone());
                        } else {
                            aliases.entry(local.clone()).or_insert_with(|| entry.mangled.clone());
                        }
                        if spec.is_export {
                            exports[idx].insert(
                                local.clone(),
                                ExportEntry {
                                    mangled: entry.mangled.clone(),
                                    private: false,
                                    is_macro: entry.is_macro,
                                },
                            );
                            own.insert(local, entry.mangled.clone());
                        }
                    }
                }
            }
        }
        if f.key != "std.prelude" {
            if let Some(pi) = prelude_idx {
                for (plain, entry) in &exports[pi] {
                    if entry.private {
                        continue;
                    }
                    if matches!(&**plain, "Thread" | "ThreadPool") {
                        continue;
                    }
                    if entry.is_macro {
                        macros.entry(plain.clone()).or_insert_with(|| entry.mangled.clone());
                    } else {
                        aliases.entry(plain.clone()).or_insert_with(|| entry.mangled.clone());
                    }
                }
            }
        }
        Ok((own, aliases, namespaces, macros, data_bindings))
    }

    /// Per-file import isolation: every user file must resolve each name it
    /// references through its own declarations, its own imports, or the
    /// prelude. The merged semantic check cannot see this because it runs
    /// once on the combined scope, where it silently accepts any
    /// UpperCamel reference and attributes lowercase misses to no file.
    pub fn isolation_errors(&self) -> Vec<Diagnostic> {
        let base = self.root.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
        let index: BTreeMap<PathBuf, usize> =
            self.files.iter().enumerate().map(|(i, f)| (f.path.clone(), i)).collect();
        let mut exports = match self.export_tables(&base, &index) {
            Ok(e) => e,
            Err(e) => return vec![e],
        };
        let prelude_idx = prelude_index(&self.files);
        let mut out = Vec::new();
        let mut traits: BTreeSet<Arc<str>> = BTreeSet::new();
        let mut variants: BTreeSet<Arc<str>> = BTreeSet::new();
        for f in &self.files {
            for decl in f.module.decls.iter() {
                match &decl.node {
                    A::Decl::Trait { name, .. } => {
                        traits.insert(name.clone());
                    }
                    A::Decl::Enum { members, .. } => {
                        for m in members {
                            variants.insert(m.name.clone());
                        }
                    }
                    _ => {}
                }
            }
        }
        for i in 0..self.files.len() {
            if is_virtual(&self.files[i].path) {
                continue;
            }
            let (own, aliases, namespaces, _, _) = match self.file_scope(i, &mut exports, &index, &base, prelude_idx) {
                Ok(s) => s,
                Err(e) => {
                    out.push(e);
                    break;
                }
            };
            check_file_isolation(
                &self.files[i],
                &own,
                &aliases,
                &namespaces,
                &traits,
                &variants,
                &mut out,
            );
        }
        out
    }
}

fn starts_uppercase(name: &str) -> bool {
    name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
}

const AMBIENT_TYS: &[&str] = &[
    "Int64", "Int32", "Int16", "Int8", "UInt", "UInt64", "UInt32", "UInt16", "UInt8", "Short",
    "Byte", "Float32", "FastFloat32", "Vec4f", "Vec4i", "Range",
];

fn prelude_variants() -> std::sync::Arc<BTreeSet<Arc<str>>> {
    static MEMBERS: std::sync::Mutex<
        Option<(String, std::sync::Arc<BTreeSet<Arc<str>>>)>,
    > = std::sync::Mutex::new(None);
    let (spec, src) = selected_prelude().unwrap_or_else(|| {
        let spec = prelude_spec(None);
        let src = load_prelude_source(&spec).unwrap_or_default();
        (spec, src)
    });
    let mut guard = MEMBERS.lock().unwrap_or_else(|e| e.into_inner());
    let stale = guard.as_ref().is_none_or(|(cached, _)| cached != &spec);
    if stale {
        let mut out = BTreeSet::new();
        let mut sources = vec![src];
        if let Ok(module) = crate::parser::Parser::parse_module(&sources[0]) {
            for decl in module.decls.iter() {
                if let A::Decl::ExportFrom(d) = &decl.node
                    && let A::ImportSource::Module(source) = &d.source
                    && crate::modules::std_rest(source) == "foundation"
                    && let Ok(foundation) = load_prelude_source(source)
                {
                    sources.push(foundation);
                }
            }
        }
        for source in &sources {
            if let Ok(module) = crate::parser::Parser::parse_module(source) {
                for decl in module.decls.iter() {
                    if let A::Decl::Enum { members, .. } = &decl.node {
                        for m in members {
                            out.insert(m.name.clone());
                        }
                    }
                }
            }
        }
        *guard = Some((spec, std::sync::Arc::new(out)));
    }
    guard
        .as_ref()
        .map(|(_, members)| members.clone())
        .unwrap_or_else(|| std::sync::Arc::new(BTreeSet::new()))
}

fn check_file_isolation(
    file: &ModuleFile,
    own: &BTreeMap<Arc<str>, String>,
    aliases: &BTreeMap<Arc<str>, String>,
    namespaces: &BTreeMap<Arc<str>, String>,
    traits: &BTreeSet<Arc<str>>,
    project_variants: &BTreeSet<Arc<str>>,
    diags: &mut Vec<Diagnostic>,
) {
    let mut extra_variants: BTreeSet<Arc<str>> = project_variants.clone();
    for decl in file.module.decls.iter() {
        if let A::Decl::Enum { members, .. } = &decl.node {
            for m in members {
                extra_variants.insert(m.name.clone());
            }
        }
    }
    let mut ck = IsoCheck {
        file: &file.path,
        own,
        aliases,
        namespaces,
        variants: prelude_variants(),
        extra_variants: &extra_variants,
        traits,
        type_params: Vec::new(),
        locals: Vec::new(),
        diags: Vec::new(),
    };
    for decl in file.module.decls.iter() {
        ck.decl(decl);
    }
    diags.extend(ck.diags);
}

struct IsoCheck<'a> {
    file: &'a PathBuf,
    own: &'a BTreeMap<Arc<str>, String>,
    aliases: &'a BTreeMap<Arc<str>, String>,
    namespaces: &'a BTreeMap<Arc<str>, String>,
    variants: std::sync::Arc<BTreeSet<Arc<str>>>,
    extra_variants: &'a BTreeSet<Arc<str>>,
    traits: &'a BTreeSet<Arc<str>>,
    type_params: Vec<BTreeSet<Arc<str>>>,
    locals: Vec<BTreeSet<Arc<str>>>,
    diags: Vec<Diagnostic>,
}

impl IsoCheck<'_> {
    fn err(&mut self, name: &str, span: Span) {
        self.diags.push(
            Diagnostic::new(Code::E303, format!("unresolved identifier `{name}`"))
                .with_span(span)
                .with_file(self.file.clone())
                .with_hint(format!("add an `import` for `{name}` to this file")),
        );
    }

    fn visible_global(&self, name: &str) -> bool {
        if self.own.contains_key(name)
            || self.aliases.contains_key(name)
            || self.namespaces.contains_key(name)
        {
            return true;
        }
        if self.variants.contains(name)
            || self.extra_variants.contains(name)
            || self.traits.contains(name)
        {
            return true;
        }
        if crate::prelude::provides(name) {
            return true;
        }
        if crate::semantic::scope_builtin(&name) {
            return true;
        }
        if AMBIENT_TYS.contains(&name) {
            return true;
        }
        name == "rnx" || name.starts_with("__rnx_")
    }

    fn visible_value(&self, name: &str) -> bool {
        if self.locals.iter().any(|s| s.contains(name)) {
            return true;
        }
        self.visible_global(name)
    }

    fn visible_ty_head(&self, name: &str) -> bool {
        if self.type_params.iter().any(|s| s.contains(name)) {
            return true;
        }
        self.visible_global(name)
    }

    fn scope<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        self.locals.push(BTreeSet::new());
        let out = f(self);
        self.locals.pop();
        out
    }

    fn with_type_params<T>(&mut self, params: &[std::sync::Arc<str>], f: impl FnOnce(&mut Self) -> T) -> T {
        self.type_params.push(params.iter().map(|p| p.clone()).collect());
        let out = f(self);
        self.type_params.pop();
        out
    }

    fn declare(&mut self, name: &Arc<str>) {
        if let Some(top) = self.locals.last_mut() {
            top.insert(name.clone());
        }
    }

    fn block(&mut self, b: &A::Block) {
        self.scope(|ck| {
            for s in &b.stmts {
                ck.stmt(s);
            }
        });
    }

    fn decl(&mut self, decl: &A::Spanned<A::Decl>) {
        match &decl.node {
            A::Decl::Fn(d) => self.func(d),
            A::Decl::Class { type_params, extends, with, members, .. } => {
                self.with_type_params(type_params, |ck| {
                    if let Some(t) = extends {
                        ck.ty(t, decl.span);
                    }
                    for t in with {
                        ck.ty(t, decl.span);
                    }
                    for m in members {
                        ck.member(m);
                    }
                });
            }
            A::Decl::Struct { type_params, members, .. } => {
                self.with_type_params(type_params, |ck| {
                    for m in members {
                        ck.member(m);
                    }
                });
            }
            A::Decl::Trait { members, .. } => {
                for m in members {
                    self.member(m);
                }
            }
            A::Decl::Interface { type_params, members, .. } => {
                self.with_type_params(type_params, |ck| {
                    for m in members {
                        ck.member(m);
                    }
                });
            }
            A::Decl::Extension { target, members, .. } => {
                self.ty(target, decl.span);
                for m in members {
                    self.member(m);
                }
            }
            A::Decl::Record { type_params, fields, .. } => {
                self.with_type_params(type_params, |ck| {
                    for f in fields {
                        ck.ty(&f.ty, decl.span);
                    }
                });
            }
            A::Decl::Enum { type_params, members, .. } => {
                self.with_type_params(type_params, |ck| {
                    for m in members {
                        for p in &m.payload {
                            ck.ty(p, decl.span);
                        }
                    }
                });
            }
            A::Decl::Const { ty, value, .. } => {
                if let Some(t) = ty {
                    self.ty(t, decl.span);
                }
                self.expr(value);
            }
            A::Decl::Stmt(s) => {
                self.scope(|ck| ck.stmt(s));
            }
            A::Decl::ExportDefault(d) => {
                self.expr(&d.expr);
            }
            A::Decl::Import(_) | A::Decl::ExportFrom(_) | A::Decl::ExportList(_) => {}
        }
    }

    fn member(&mut self, m: &A::Spanned<A::ClassMember>) {
        match &m.node {
            A::ClassMember::Field(f) => {
                if let Some(t) = &f.ty {
                    self.ty(t, m.span);
                }
                if let Some(v) = &f.value {
                    self.expr(v);
                }
            }
            A::ClassMember::Method(d) => self.func(d),
            A::ClassMember::Init { params, body } => {
                self.scope(|ck| {
                    for p in params {
                        ck.param(p);
                    }
                    ck.block(body);
                });
            }
            A::ClassMember::Deinit(b) => self.scope(|ck| ck.block(b)),
            A::ClassMember::OnReload { params, body } => {
                self.scope(|ck| {
                    for p in params {
                        ck.param(p);
                    }
                    ck.block(body);
                });
            }
        }
    }

    fn func(&mut self, d: &A::FnDecl) {
        self.with_type_params(&d.type_params, |ck| {
            for p in &d.params {
                if let Some(t) = &p.ty {
                    ck.ty(t, p.span);
                }
            }
            if let Some(t) = &d.ret {
                ck.ty(t, Span { start: 0, end: 0 });
            }
            ck.scope(|ck| {
                for p in &d.params {
                    ck.declare(&p.name);
                }
                for p in &d.params {
                    if let Some(v) = &p.default {
                        ck.expr(v);
                    }
                }
                match &d.body {
                    A::FnBody::Block(b) => ck.block(b),
                    A::FnBody::Expr(e) => ck.expr(e),
                }
            });
        });
    }

    fn param(&mut self, p: &A::Param) {
        if let Some(t) = &p.ty {
            self.ty(t, p.span);
        }
        if let Some(v) = &p.default {
            self.expr(v);
        }
        self.declare(&p.name);
    }

    fn ty(&mut self, t: &A::Type, span: Span) {
        if !t.union.is_empty() {
            for x in &t.union {
                self.ty(x, span);
            }
            return;
        }
        if !t.tuple.is_empty() {
            for x in &t.tuple {
                self.ty(x, span);
            }
            return;
        }
        if let Some(sig) = t.fn_sig.as_ref() {
            for p in &sig.params {
                self.ty(p, span);
            }
            if let Some(r) = sig.ret.as_ref() {
                self.ty(r, span);
            }
            return;
        }
        if let Some(first) = t.path.first() {
            if !self.resolved_ty_head(first) {
                self.err(first, span);
            }
        }
        for a in &t.args {
            self.ty(a, span);
        }
    }

    fn resolved_ty_head(&self, first: &str) -> bool {
        if first == "fn" {
            return true;
        }
        if matches!(first, "Option" | "Str" | "Poll") {
            return true;
        }
        self.visible_ty_head(first)
    }

    fn stmt(&mut self, s: &A::Spanned<A::Stmt>) {
        match &s.node {
            A::Stmt::Var { ty, value, name, .. } => {
                if let Some(t) = ty {
                    self.ty(t, s.span);
                }
                self.expr(value);
                self.declare(name);
            }
            A::Stmt::DestructureTuple { names, ty, value } => {
                if let Some(t) = ty {
                    self.ty(t, s.span);
                }
                self.expr(value);
                for n in names {
                    self.declare(n);
                }
            }
            A::Stmt::DestructureRecord { fields, rest, value } => {
                self.expr(value);
                for (_, local) in fields {
                    self.declare(local);
                }
                if let Some(r) = rest {
                    self.declare(r);
                }
            }
            A::Stmt::DestructureArray { names, rest, value } => {
                self.expr(value);
                for n in names.iter().chain(rest.iter()) {
                    self.declare(n);
                }
            }
            A::Stmt::Assign { target, value, .. } => {
                self.expr(target);
                self.expr(value);
            }
            A::Stmt::Expr(e) => self.expr(e),
            A::Stmt::If { cond, then, otherwise } => {
                match cond {
                    A::IfCond::Expr(e) => {
                        self.expr(e);
                        if let A::Expr::Is { base, .. } = &e.node {
                            if let A::Expr::Ident(n) = &base.node {
                                let name = n.clone();
                                self.scope(|ck| {
                                    ck.declare(&name);
                                    ck.block(then);
                                });
                                if let Some(el) = otherwise {
                                    self.else_(el);
                                }
                                return;
                            }
                        }
                        self.block(then);
                        if let Some(el) = otherwise {
                            self.else_(el);
                        }
                    }
                    A::IfCond::Let { name, value } => {
                        self.expr(value);
                        let name = name.clone();
                        self.scope(|ck| {
                            ck.declare(&name);
                            ck.block(then);
                        });
                        if let Some(el) = otherwise {
                            self.else_(el);
                        }
                    }
                }
            }
            A::Stmt::For { binding, iter, body } => {
                self.expr(iter);
                let names = match binding {
                    A::ForBinding::One(n) => vec![n.clone()],
                    A::ForBinding::Many(ns) => ns.clone(),
                };
                self.scope(|ck| {
                    for n in &names {
                        ck.declare(n);
                    }
                    ck.block(body);
                });
            }
            A::Stmt::While { cond, body } => {
                self.expr(cond);
                self.block(body);
            }
            A::Stmt::DoWhile { body, cond } => {
                self.block(body);
                self.expr(cond);
            }
            A::Stmt::Switch { scrutinee, cases, default } => {
                self.expr(scrutinee);
                let narrow = match &scrutinee.node {
                    A::Expr::Ident(n) => Some(n.clone()),
                    _ => None,
                };
                for c in cases {
                    let mut binds = Vec::new();
                    Self::pattern_binds(&c.pattern, &mut binds);
                    let is_pat = matches!(&c.pattern, A::Pattern::Is(_));
                    if is_pat {
                        if let A::Pattern::Is(t) = &c.pattern {
                            self.ty(t, s.span);
                        }
                        if let Some(n) = &narrow {
                            binds.push(n.clone());
                        }
                    }
                    self.scope(|ck| {
                        for b in &binds {
                            ck.declare(b);
                        }
                        if !is_pat {
                            ck.pattern_uses(&c.pattern, &binds);
                        }
                        if let Some(g) = &c.guard {
                            ck.expr(g);
                        }
                        for st in &c.body {
                            ck.stmt(st);
                        }
                    });
                }
                if let Some(stmts) = default {
                    self.scope(|ck| {
                        for st in stmts {
                            ck.stmt(st);
                        }
                    });
                }
            }
            A::Stmt::Return(e) => {
                if let Some(e) = e {
                    self.expr(e);
                }
            }
            A::Stmt::Assert(e) => self.expr(e),
            A::Stmt::Defer(b) => self.block(b),
            A::Stmt::Guard { name, value, otherwise } => {
                self.expr(value);
                self.declare(name);
                self.block(otherwise);
            }
            A::Stmt::Try { body, catch, finally } => {
                self.block(body);
                if let Some((name, block)) = catch {
                    let name = name.clone();
                    self.scope(|ck| {
                        ck.declare(&name);
                        ck.block(block);
                    });
                }
                if let Some(b) = finally {
                    self.block(b);
                }
            }
            A::Stmt::Throw(e) => {
                if let Some(e) = e {
                    self.expr(e);
                }
            }
            A::Stmt::UnsafeBlock(b) => self.block(b),
            A::Stmt::ArenaBlock { arena, body } => {
                self.expr(arena);
                self.block(body);
            }
            A::Stmt::Slot { body, .. } => self.block(body),
            A::Stmt::Spread { value, .. } => self.expr(value),
            A::Stmt::Break
            | A::Stmt::Continue
            | A::Stmt::Fallthrough
            | A::Stmt::Pass
            | A::Stmt::Empty => {}
        }
    }

    fn else_(&mut self, el: &A::Else) {
        match el {
            A::Else::Block(b) => self.block(b),
            A::Else::If(s) => self.stmt(s),
        }
    }

    fn pattern_binds(p: &A::Pattern, out: &mut Vec<Arc<str>>) {
        match p {
            A::Pattern::Enum { args, .. } => {
                for a in args {
                    match a {
                        A::Pattern::Literal(e) => {
                            if let A::Expr::Ident(n) = &e.node {
                                out.push(n.clone());
                            }
                        }
                        nested => Self::pattern_binds(nested, out),
                    }
                }
            }
            _ => {}
        }
    }

    fn pattern_uses(&mut self, p: &A::Pattern, bound: &[Arc<str>]) {
        match p {
            A::Pattern::Literal(e) => {
                if let A::Expr::Ident(n) = &e.node {
                    if bound.iter().any(|b| &**b == &**n) {
                        return;
                    }
                }
                self.expr(e);
            }
            A::Pattern::Range { lo, hi, .. } => {
                self.expr(lo);
                self.expr(hi);
            }
            A::Pattern::Enum { path, args } => {
                if let Some(first) = path.first() {
                    if !matches!(&**first, "Some" | "None" | "Option")
                        && !self.visible_global(first)
                    {
                        self.err(first, Span { start: 0, end: 0 });
                    }
                }
                for a in args {
                    self.pattern_uses(a, bound);
                }
            }
            A::Pattern::Is(t) => self.ty(t, Span { start: 0, end: 0 }),
            A::Pattern::Wildcard => {}
        }
    }

    fn expr(&mut self, e: &A::Spanned<A::Expr>) {
        match &e.node {
            A::Expr::RegexLit { .. } => {}
            A::Expr::Markup(m) => {
                if let Some(callee) = &m.callee {
                    self.expr(callee);
                }
                for t in &m.type_args {
                    self.ty(t, e.span);
                }
                for attr in &m.attrs {
                    if let Some(v) = &attr.value {
                        self.expr(v);
                    }
                }
                for child in &m.children {
                    match child {
                        A::MarkupChild::Expr(x) | A::MarkupChild::Element(x) => self.expr(x),
                        A::MarkupChild::Text { .. } => {}
                    }
                }
            }
            A::Expr::Ident(n) => {
                if &**n == "this" || &**n == "super" {
                    return;
                }
                if matches!(&**n, "Some" | "None" | "Option") {
                    return;
                }
                if !starts_uppercase(n) {
                    return;
                }
                if !self.visible_value(n) {
                    self.err(n, e.span);
                }
            }
            A::Expr::This
            | A::Expr::Super
            | A::Expr::Bool(_)
            | A::Expr::Null
            | A::Expr::Int(_)
            | A::Expr::UInt(_)
            | A::Expr::Float(_) => {}
            A::Expr::Interp(parts) => {
                for part in parts {
                    if let A::InterpPart::Expr(x) = part {
                        self.expr(x);
                    }
                }
            }
            A::Expr::Bytes(_) => {}
            A::Expr::Array(items) => {
                for i in items {
                    self.expr(&i.expr);
                }
            }
            A::Expr::Record(fields) => {
                for x in fields {
                    self.expr(x.value());
                }
            }
            A::Expr::MapLiteral(entries) => {
                for x in entries {
                    self.expr(x.value());
                }
            }
            A::Expr::Binary { lhs, rhs, .. } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            A::Expr::Unary { rhs, .. } => self.expr(rhs),
            A::Expr::Postfix { expr, .. } => self.expr(expr),
            A::Expr::Ternary { cond, then, otherwise } => {
                self.expr(cond);
                self.expr(then);
                self.expr(otherwise);
            }
            A::Expr::Coalesce { lhs, rhs } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            A::Expr::OptChain { base, .. } => self.expr(base),
            A::Expr::OptCall { base, args, .. } => {
                self.expr(base);
                for a in args {
                    self.expr(&a.value);
                }
            }
            A::Expr::Range { lo, hi, .. } => {
                self.expr(lo);
                self.expr(hi);
            }
            A::Expr::Call { callee, type_args, args, trailing } => {
                if !matches!(&callee.node, A::Expr::ImplicitMember(_)) {
                    self.expr(callee);
                }
                for t in type_args {
                    self.ty(t, e.span);
                }
                for a in args {
                    self.expr(&a.value);
                }
                if let Some(b) = trailing {
                    self.block(b);
                }
            }
            A::Expr::New { target, type_args, args } => {
                let first = target.split('.').next().unwrap_or(target);
                if !matches!(first, "Some" | "None" | "Option") && !self.visible_value(first) {
                    self.err(first, e.span);
                }
                for t in type_args {
                    self.ty(t, e.span);
                }
                for a in args {
                    self.expr(&a.value);
                }
            }
            A::Expr::Index { base, index } => {
                self.expr(base);
                self.expr(index);
            }
            A::Expr::Member { base, .. } => self.expr(base),
            A::Expr::Cast { expr, ty } => {
                self.ty(ty, e.span);
                self.expr(expr);
            }
            A::Expr::Is { base, target } => {
                self.ty(target, e.span);
                self.expr(base);
            }
            A::Expr::ImplicitMember(_) => {}
            A::Expr::Macro { name, args, .. } => {
                let owned_by_later_pass = crate::macros::is_syntax_macro(name)
                    || matches!(
                        &**name,
                        "Assert"
                            | "PanicIf"
                            | "Some"
                            | "None"
                            | "Option"
                            | "StaticAssert"
                            | "CompTime"
                    );
                if !owned_by_later_pass && !self.visible_value(name) {
                    self.err(name, e.span);
                }
                for a in args {
                    self.expr(a);
                }
            }
            A::Expr::Closure { params, ret, body, .. } => {
                for p in params {
                    if let Some(t) = &p.ty {
                        self.ty(t, e.span);
                    }
                }
                if let Some(t) = ret {
                    self.ty(t, e.span);
                }
                self.scope(|ck| {
                    for p in params {
                        ck.declare(&p.name);
                    }
                    for p in params {
                        if let Some(v) = &p.default {
                            ck.expr(v);
                        }
                    }
                    match body {
                        A::FnBody::Block(b) => ck.block(b),
                        A::FnBody::Expr(x) => ck.expr(x),
                    }
                });
            }
            A::Expr::UnsafeBlock(b) => self.block(b),
            A::Expr::Await(inner) | A::Expr::Propagate(inner) => self.expr(inner),
            A::Expr::Tuple(items) => {
                for i in items {
                    self.expr(i);
                }
            }
            A::Expr::TupleGet { base, .. } => self.expr(base),
            A::Expr::Switch { scrutinee, cases, default } => {
                self.expr(scrutinee);
                let narrow = match &scrutinee.node {
                    A::Expr::Ident(n) => Some(n.clone()),
                    _ => None,
                };
                for c in cases {
                    let mut binds = Vec::new();
                    Self::pattern_binds(&c.pattern, &mut binds);
                    let is_pat = matches!(&c.pattern, A::Pattern::Is(_));
                    if is_pat {
                        if let A::Pattern::Is(t) = &c.pattern {
                            self.ty(t, e.span);
                        }
                        if let Some(n) = &narrow {
                            binds.push(n.clone());
                        }
                    }
                    self.scope(|ck| {
                        for b in &binds {
                            ck.declare(b);
                        }
                        if !is_pat {
                            ck.pattern_uses(&c.pattern, &binds);
                        }
                        if let Some(g) = &c.guard {
                            ck.expr(g);
                        }
                        match &c.body {
                            A::SwitchExprBody::Expr(x) => ck.expr(x),
                            A::SwitchExprBody::Block(b) => ck.block(b),
                        }
                    });
                }
                if let Some(d) = default {
                    self.scope(|ck| match d {
                        A::SwitchExprBody::Expr(x) => ck.expr(x),
                        A::SwitchExprBody::Block(b) => ck.block(b),
                    });
                }
            }
        }
    }
}

pub fn ns_class_name(alias: &str, key: &str) -> String {    format!("__ns_{key}.{alias}")
}

pub fn parse_ns_class(name: &str) -> Option<(String, String)> {
    let rest = name.strip_prefix("__ns_")?;
    let (key, alias) = rest.rsplit_once('.')?;
    if key.is_empty() || alias.is_empty() {
        return None;
    }
    Some((alias.to_string(), key.to_string()))
}

pub const STD_SCOPE: &str = "@std/";
pub const STD_BARE: &str = "std/";

pub fn is_std_spec(source: &str) -> bool {
    source == "@std"
        || source.starts_with(STD_SCOPE)
        || source == "std"
        || source.starts_with(STD_BARE)
}

pub fn std_rest(source: &str) -> &str {
    source
        .strip_prefix(STD_SCOPE)
        .or_else(|| source.strip_prefix(STD_BARE))
        .unwrap_or("")
}
pub const PRELUDE_SPEC: &str = "@std/prelude";

static SELECTED_PRELUDE: std::sync::Mutex<Option<Arc<(String, String)>>> =
    std::sync::Mutex::new(None);

fn project_scope_root(project_root: &Path) -> PathBuf {
    project::find_workspace_root(project_root).unwrap_or_else(|| project_root.to_path_buf())
}

fn prelude_spec_with_target(
    project_root: &Path,
    cfg: Option<&ProjectConfig>,
    target: &sysroot::target::Target,
) -> String {
    let scope_root = project_scope_root(project_root);
    if let Some(cfg) = cfg
        && let Some(crate::project::DependencySpec::Alias { package, .. }) =
            cfg.dependencies.get(PRELUDE_SPEC)
    {
        return match resolve_alias_spec(&scope_root, cfg, PRELUDE_SPEC, &mut Vec::new()) {
            Ok((name, _)) => name,
            Err(_) => package.clone(),
        };
    }
    if !target.prelude.is_empty() {
        return target.prelude.clone();
    }
    PRELUDE_SPEC.to_string()
}

pub fn prelude_spec(cfg: Option<&ProjectConfig>) -> String {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    prelude_spec_with_target(&cwd, cfg, &sysroot::target::active_target())
}

pub(crate) fn selected_prelude() -> Option<(String, String)> {
    SELECTED_PRELUDE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_deref()
        .cloned()
}

pub(crate) fn selected_prelude_entry() -> Option<Arc<(String, String)>> {
    SELECTED_PRELUDE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

fn install_prelude_source(spec: &str, source: &str) {
    *SELECTED_PRELUDE
        .lock()
        .unwrap_or_else(|e| e.into_inner()) =
        Some(Arc::new((spec.to_string(), source.to_string())));
}

fn prelude_virtual_path(_spec: &str) -> PathBuf {
    // Prelude declarations keep the stable virtual key so catalog names such
    // as `std.prelude.Result` stay put even when the bytes come from another
    // package.
    PathBuf::from(PRELUDE_SPEC)
}

fn prepare_prelude(
    project_root: Option<&Path>,
    cfg: Option<&ProjectConfig>,
) -> Result<(), Diagnostic> {
    let fallback = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let root = project_root.unwrap_or(fallback.as_path());
    let spec = prelude_spec_with_target(root, cfg, &sysroot::target::active_target());
    let source = load_prelude_source_at(root, &spec)?;
    install_prelude_source(&spec, &source);
    crate::prelude::validate_catalog(&crate::prelude::load_names(&source))?;
    Ok(())
}

fn load_prelude_source_at(project_root: &Path, spec: &str) -> Result<String, Diagnostic> {
    let from = project_root.join("__rnx_prelude__.rnx");
    if is_std_spec(spec) {
        let rest = std_rest(spec);
        if rest.is_empty() {
            return Err(Diagnostic::new(
                Code::E108,
                format!("cannot resolve prelude module `{spec}`"),
            )
            .with_hint("use `@std/prelude` or a package name"));
        }
        return load_std_module_source_at(&from, rest, StdGating::Target);
    }
    let (target, _, _) = resolve_package(&from, spec)?;
    std::fs::read_to_string(&target).map_err(|e| {
        Diagnostic::new(
            Code::E108,
            format!("cannot read prelude `{target}`: {e}", target = target.display()),
        )
    })
}

pub fn load_prelude_source(spec: &str) -> Result<String, Diagnostic> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    load_prelude_source_at(&cwd, spec)
}

fn target_prelude_override() -> Option<String> {
    let prelude = sysroot::target::active_target().prelude;
    if prelude.is_empty() || prelude == PRELUDE_SPEC {
        None
    } else {
        Some(prelude)
    }
}

fn scheme_hint(source: &str) -> String {
    if let Some(rest) = source.strip_prefix("std:") {
        return format!("scheme prefixes are removed; use `@std/{rest}` instead");
    }
    if let Some(rest) = source.strip_prefix("pkg:") {
        if rest.contains(':') {
            return "scheme prefixes are removed; use `<pkg>` or `<pkg>/<sub>` instead".to_string();
        }
        let (pkg, sub) = match rest.split_once('/') {
            Some((p, s)) => (p, format!("/{s}")),
            None => (rest, String::new()),
        };
        return format!("scheme prefixes are removed; use `{pkg}{sub}` instead");
    }
    "scheme prefixes are removed; use `./path`, `@std/<mod>`, `@<scope>/<pkg>`, or `<pkg>` instead".to_string()
}

fn scheme_error(source: &str) -> Diagnostic {
    Diagnostic::new(Code::E108, format!("cannot resolve module `{source}`")).with_hint(scheme_hint(source))
}

static PROJECT_MOUNT: std::sync::Mutex<BTreeMap<PathBuf, String>> =
    std::sync::Mutex::new(BTreeMap::new());

fn mount_lock() -> std::sync::MutexGuard<'static, BTreeMap<PathBuf, String>> {
    PROJECT_MOUNT.lock().unwrap_or_else(|e| e.into_inner())
}

fn normalize_mount(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            std::path::Component::Normal(s) => out.push(s),
            std::path::Component::RootDir | std::path::Component::Prefix(_) => {}
        }
    }
    out
}

static MOUNT_NONEMPTY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn mount_nonempty() -> bool {
    MOUNT_NONEMPTY.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn project_mount(path: &Path, source: String) {
    mount_lock().insert(normalize_mount(path), source);
    MOUNT_NONEMPTY.store(true, std::sync::atomic::Ordering::Relaxed);
}

pub fn project_unmount_all() {
    mount_lock().clear();
    MOUNT_NONEMPTY.store(false, std::sync::atomic::Ordering::Relaxed);
}

fn project_get(path: &Path) -> Option<String> {
    if !mount_nonempty() {
        return None;
    }
    mount_lock().get(&normalize_mount(path)).cloned()
}

fn project_has(path: &Path) -> bool {
    if !mount_nonempty() {
        return false;
    }
    mount_lock().contains_key(&normalize_mount(path))
}

fn canonical(path: &Path) -> Result<PathBuf, Diagnostic> {
    if mount_nonempty() && project_has(path) {
        return Ok(normalize_mount(path));
    }
    std::fs::canonicalize(path)
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot read `{}`: {e}", path.display())))
}

fn is_virtual(path: &Path) -> bool {
    path.as_os_str().as_encoded_bytes().starts_with(STD_SCOPE.as_bytes())
}

fn prelude_index(files: &[ModuleFile]) -> Option<usize> {
    files.iter().position(|f| f.key == "std.prelude" && is_virtual(&f.path))
}

fn std_key(path: &Path) -> String {
    let s = path.to_string_lossy();
    let rest = s.strip_prefix(STD_SCOPE).unwrap_or(&s);
    let mut out = String::from("std");
    for part in rest.split('/') {
        out.push_str(".");
        out.push_str(part);
    }
    out
}

fn std_submodule(path: &Path) -> String {
    let s = path.to_string_lossy();
    s.strip_prefix(STD_SCOPE).unwrap_or(&s).to_string()
}

pub(crate) fn trace_step(step: &mut Option<std::time::Instant>, label: &str) {
    let Some(start) = *step else {
        return;
    };
    eprintln!("[rnx dev] {label}: {}ms", start.elapsed().as_millis());
    *step = Some(std::time::Instant::now());
}

const PARSE_CACHE_BUDGET_BYTES: u64 = 256 * 1024 * 1024;
const PARSE_CACHE_MAX_ENTRIES: usize = 4096;
const PARSE_DIGEST_MEMO_MAX: usize = 1024;

type ParseStamp = (u64, std::time::SystemTime);
type ParseKey = (PathBuf, [u8; 32]);

fn file_stamp(path: &Path) -> Option<ParseStamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH)))
}

fn sha256_digest(src: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(src.as_bytes());
    hasher.finalize().into()
}

fn parse_digest_memo() -> &'static Mutex<BTreeMap<(PathBuf, u64, std::time::SystemTime), [u8; 32]>> {
    static MEMO: OnceLock<Mutex<BTreeMap<(PathBuf, u64, std::time::SystemTime), [u8; 32]>>> =
        OnceLock::new();
    MEMO.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn parse_digest_for(path: &Path, stamp: Option<ParseStamp>, src: &str) -> ([u8; 32], bool) {
    if let Some((len, mtime)) = stamp
        && len == src.len() as u64
    {
        let key = (path.to_path_buf(), len, mtime);
        if let Some(digest) = parse_digest_memo()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .copied()
        {
            return (digest, true);
        }
        let digest = sha256_digest(src);
        let mut memo = parse_digest_memo().lock().unwrap_or_else(|e| e.into_inner());
        if memo.len() >= PARSE_DIGEST_MEMO_MAX {
            memo.clear();
        }
        memo.insert(key, digest);
        return (digest, false);
    }
    (sha256_digest(src), false)
}

struct ParseEntry {
    module: Arc<A::Module>,
    used: u64,
    weight: u64,
}

struct ParseCache {
    map: BTreeMap<ParseKey, ParseEntry>,
    lru: BTreeSet<(u64, ParseKey)>,
    tick: u64,
    weight: u64,
}

fn parse_cache() -> &'static Mutex<ParseCache> {
    static CACHE: OnceLock<Mutex<ParseCache>> = OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(ParseCache {
            map: BTreeMap::new(),
            lru: BTreeSet::new(),
            tick: 0,
            weight: 0,
        })
    })
}

fn parse_cache_get(key: &ParseKey) -> Option<Arc<A::Module>> {
    let mut cache = parse_cache().lock().unwrap_or_else(|e| e.into_inner());
    cache.tick += 1;
    let tick = cache.tick;
    let (used, module) = {
        let entry = cache.map.get_mut(key)?;
        (entry.used, Arc::clone(&entry.module))
    };
    cache.lru.remove(&(used, key.clone()));
    cache.lru.insert((tick, key.clone()));
    if let Some(entry) = cache.map.get_mut(key) {
        entry.used = tick;
    }
    Some(module)
}

fn parse_cache_put(key: ParseKey, module: Arc<A::Module>, weight: u64) {
    let mut cache = parse_cache().lock().unwrap_or_else(|e| e.into_inner());
    cache.tick += 1;
    let tick = cache.tick;
    if let Some(old) = cache.map.insert(
        key.clone(),
        ParseEntry { module, used: tick, weight },
    ) {
        cache.weight = cache.weight.saturating_sub(old.weight);
        cache.lru.remove(&(old.used, key.clone()));
    }
    cache.lru.insert((tick, key));
    cache.weight = cache.weight.saturating_add(weight);
    while cache.map.len() > 1
        && (cache.weight > PARSE_CACHE_BUDGET_BYTES
            || cache.map.len() > PARSE_CACHE_MAX_ENTRIES)
    {
        let Some(&(used, ref old_key)) = cache.lru.iter().next() else {
            break;
        };
        let old_key = old_key.clone();
        cache.lru.remove(&(used, old_key.clone()));
        if let Some(old) = cache.map.remove(&old_key) {
            cache.weight = cache.weight.saturating_sub(old.weight);
        }
    }
}

fn parse_cached_stamp(path: &Path) -> Option<Arc<A::Module>> {
    let (len, mtime) = file_stamp(path)?;
    let digest = parse_digest_memo()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(path.to_path_buf(), len, mtime))
        .copied()?;
    parse_cache_get(&(path.to_path_buf(), digest))
}

fn parse_cached_at(path: &Path, src: &str) -> Result<Arc<A::Module>, Vec<Diagnostic>> {
    let (digest, _) = parse_digest_for(path, file_stamp(path), src);
    let key: ParseKey = (path.to_path_buf(), digest);
    if let Some(module) = parse_cache_get(&key) {
        return Ok(module);
    }
    let module = Arc::new(crate::parser::Parser::parse_module_all(src)?);
    parse_cache_put(key, Arc::clone(&module), src.len() as u64);
    Ok(module)
}

fn parse_cached_one_at(path: &Path, src: &str) -> Result<Arc<A::Module>, Diagnostic> {
    parse_cached_at(path, src).map_err(|mut errs| {
        if errs.is_empty() {
            Diagnostic::new(Code::E108, "parse failed")
        } else {
            errs.remove(0)
        }
    })
}

fn read_source(path: &Path) -> Result<String, Diagnostic> {
    if is_virtual(path) {
        if path == Path::new(PRELUDE_SPEC)
            && let Some((_, src)) = selected_prelude()
        {
            return Ok(src);
        }
        if let Some(real) = STD_OVERLAY
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(path)
            .cloned()
        {
            return std::fs::read_to_string(&real).map_err(|e| {
                Diagnostic::new(Code::E108, format!("cannot read `{}`: {e}", real.display()))
            });
        }
        let rest = std_submodule(path);
        let name = format!("@std/{rest}");
        if let Some(cached) = crate::depcache::bytes_get(path) {
            return Ok((*cached).clone());
        }
        if let Some(src) = crate::stdvfs::std_source_result(&rest)? {
            return Ok(src);
        }
        if cfg!(target_arch = "wasm32") {
            return Err(playground_std_error(&name));
        }
        if !crate::stdvfs::is_known_module(&rest) {
            return Err(Diagnostic::new(
                Code::E108,
                format!("unknown standard library module `{name}`"),
            ));
        }
        return Err(std_cache_miss_error(&name, &std_cache_registry()));
    }
    if let Some(src) = project_get(path) {
        return Ok(src);
    }
    if let Some(src) = crate::depcache::bytes_get(path) {
        return Ok((*src).clone());
    }
    std::fs::read_to_string(path)
        .map_err(|e| Diagnostic::new(Code::E108, format!("cannot read `{}`: {e}", path.display())))
}

fn module_key(root_base: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root_base).unwrap_or(path);
    let mut parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    if let Some(last) = parts.last_mut() {
        if let Some(stem) = last.strip_suffix(".rnx") {
            *last = stem.to_string();
        }
    }
    parts.join(".")
}

fn resolve_source(from: &Path, _base: &Path, source: &str) -> Result<PathBuf, Diagnostic> {
    resolve_import(from, source).map(|(target, _)| target)
}

fn virtual_package_ctx(file: &Path) -> Result<Option<(PathBuf, Arc<ProjectConfig>)>, Diagnostic> {
    let rest = file.to_string_lossy();
    let rest = rest.strip_prefix(STD_SCOPE).unwrap_or(&rest);
    let Some(top) = rest.split('/').next().filter(|name| !name.is_empty()) else {
        return Ok(None);
    };
    let pkg = format!("@std/{top}");
    let Some(anchor) = std::env::current_dir()
        .ok()
        .map(|cwd| crate::fetch::cache_anchor(&cwd))
    else {
        return Ok(None);
    };
    let Some(dir) = crate::fetch::local_override_dir(&pkg, &anchor)
        .or_else(|| crate::stdvfs::seeded_std_package_dir(&pkg))
    else {
        return Ok(None);
    };
    Ok(ProjectConfig::load_from_dir(&dir)?.map(|cfg| (dir, cfg)))
}

fn package_ctx_of(file: &Path) -> Result<Option<(PathBuf, Arc<ProjectConfig>)>, Diagnostic> {
    if is_virtual(file) {
        return virtual_package_ctx(file);
    }
    let dir = file.parent().unwrap_or(Path::new("."));
    match project::find_project_root(dir) {
        None => Ok(None),
        Some(root) => match ProjectConfig::load_from_dir(&root)? {
            Some(cfg) => Ok(Some((root, cfg))),
            None => Ok(None),
        },
    }
}

fn resolve_import(from: &Path, source: &str) -> Result<(PathBuf, Option<PathBuf>), Diagnostic> {
    resolve_import_meta(from, source).map(|(target, dep_root, _)| (target, dep_root))
}

pub(crate) fn graph_file_source(path: &Path) -> Option<String> {
    read_source(path).ok()
}

pub(crate) fn resolve_import_target(from: &Path, source: &str) -> Option<PathBuf> {
    resolve_import_meta(from, source).map(|(target, _, _)| target).ok()
}

fn resolve_import_meta(
    from: &Path,
    source: &str,
) -> Result<(PathBuf, Option<PathBuf>, Option<(String, String)>), Diagnostic> {
    if let Some(hit) = crate::depcache::memo_lookup(from, source) {
        return Ok(hit);
    }
    if source.contains(':') {
        return Err(scheme_error(source));
    }
    if is_std_spec(source) {
        let rest = std_rest(source);
        if rest.is_empty() {
            return Err(Diagnostic::new(
                Code::E108,
                format!("cannot resolve module `{source}`"),
            )
            .with_hint("use `@std/<module>`, e.g. `@std/time`"));
        }
        let empty: BTreeMap<String, RegistryConfig> = BTreeMap::new();
        return resolve_std_with_registries(from, source, rest, None, &empty);
    }
    if source.starts_with('.') {
        return resolve_relative(from, source).map(|(t, d)| (t, d, None));
    }
    resolve_package(from, source)
}

/// `@std/*` through the same-domain registry server under the hood: exact
/// pinned version from the global pin file, integrity-checked cache,
/// registry download on a miss. Explicit `dependencies` semver entries
/// override the pin like any other package. No URL imports exist in user
/// code; all fetching here is toolchain-initiated.
///
/// The resolved path is ALWAYS the virtual `@std/<rest>` path, so module
/// keys and merged output are identical online and offline. A registry hit
/// only swaps the *bytes* behind it via the overlay read by `read_source`.
/// A VFS hit (tests, playground preloads) short-circuits before any cache
/// or network access. Offline with an empty cache fails loudly as E108
/// naming the registry with an `rnx download` hint.
fn resolve_std_with_registries(
    from: &Path,
    source: &str,
    rest: &str,
    default: Option<&RegistryConfig>,
    overrides: &BTreeMap<String, RegistryConfig>,
) -> Result<(PathBuf, Option<PathBuf>, Option<(String, String)>), Diagnostic> {
    let virtual_path = PathBuf::from(format!("{STD_SCOPE}{rest}"));
    let (pkg, sub) = match rest.split_once('/') {
        Some((top, s)) => (format!("@std/{top}"), Some(s)),
        None => (format!("@std/{rest}"), None),
    };
    let meta = Some((pkg.clone(), crate::depcache::KIND_STD.to_string()));
    if let Some((proj_root, cfg)) = package_ctx_of(from)?
        && matches!(
            cfg.dependencies.get(&pkg),
            Some(crate::project::DependencySpec::Alias { .. })
        )
    {
        let scope_root =
            project::find_workspace_root(&proj_root).unwrap_or_else(|| proj_root.clone());
        let (real, resolved) = resolve_alias_spec(&scope_root, &cfg, &pkg, &mut Vec::new())?;
        let (dep_root, dep_cfg, _) =
            resolve_dep_source(&proj_root, &cfg, &pkg, &real, &resolved)?;
        let target = resolve_subpath_target(&dep_root, sub, &dep_cfg, &pkg, source)?;
        set_std_overlay(&virtual_path, &target);
        return Ok((virtual_path, None, meta));
    }
    if pkg == PRELUDE_SPEC
        && let Some(spec) = target_prelude_override()
    {
        if is_std_spec(&spec) {
            let target_rest = std_rest(&spec);
            if !target_rest.is_empty() {
                let prelude = load_std_module_source_at(from, target_rest, StdGating::Target)?;
                install_prelude_source(&spec, &prelude);
                crate::prelude::validate_catalog(&crate::prelude::load_names(&prelude))?;
                clear_std_overlay(&virtual_path);
                return Ok((virtual_path, None, meta));
            }
        } else {
            let (target, _, _) = resolve_package(from, &spec)?;
            set_std_overlay(&virtual_path, &target);
            return Ok((virtual_path, None, meta));
        }
    }
    if cfg!(target_arch = "wasm32") {
        if crate::stdvfs::std_source_result(rest)?.is_some() {
            return Ok((virtual_path, None, meta));
        }
        return Err(playground_std_error(source));
    }
    if !crate::stdvfs::is_known_module(rest) {
        return Err(Diagnostic::new(
            Code::E108,
            format!("unknown standard library module `{source}`"),
        ));
    }
    if crate::stdvfs::get(rest).is_some() {
        clear_std_overlay(&virtual_path);
        return Ok((virtual_path, None, meta));
    }
    if let Some(err) = crate::sysroot::validation_error() {
        return Err(Diagnostic::new(Code::E108, format!("invalid sysroot: {err}"))
            .with_hint("point RNX_SYSROOT or --sysroot at a sysroot root carrying sysroot.json"));
    }
    let anchor = std_vendor_anchor(from);
    let explicit_vendor = std::env::var(crate::fetch::LOCAL_VENDOR_ENV)
        .is_ok_and(|v| !v.trim().is_empty());
    if explicit_vendor
        && let Some(dir) = crate::fetch::local_override_dir(&pkg, &anchor)
        && let Ok(Some(cfg)) = ProjectConfig::load_from_dir(&dir)
    {
        ensure_target_capabilities(&cfg.name, &cfg)?;
        if let Ok(target) = resolve_subpath_target(&dir, sub.as_deref(), &cfg, &pkg, source) {
            crate::fetch::note_local_override(&pkg, &cfg.version, &dir);
            set_std_overlay(&virtual_path, &target);
            return Ok((virtual_path, None, meta));
        }
    }
    let (default_owned, owned_overrides, explicit, locked) = std_ctx_for(from, &pkg);
    let default_ref = default.or(default_owned.as_ref());
    let mut merged = owned_overrides;
    for (k, v) in overrides {
        merged.entry(k.clone()).or_insert_with(|| v.clone());
    }
    let base = crate::fetch::registry_base_for(&pkg, default_ref, &merged);
    let pin_ver = crate::stdlib_seed::read_std_pin()
        .and_then(|pin| pin.packages.get(&pkg).cloned());
    let fallback = crate::stdvfs::pin_version();
    if explicit.is_none()
        && locked.is_none()
        && default_ref.is_none()
        && merged.is_empty()
        && overrides.is_empty()
        && pin_ver.as_deref().is_none_or(|v| v == fallback)
        && crate::stdvfs::std_source_result(rest)?.is_some()
    {
        clear_std_overlay(&virtual_path);
        return Ok((virtual_path, None, meta));
    }
    let requirement = explicit.clone().or_else(|| pin_ver.clone()).unwrap_or(fallback);
    let pinned = locked.or_else(|| match &explicit {
        None => pin_ver.or_else(|| exact_version(&requirement)),
        Some(range) => exact_version(range),
    });
    let have = crate::fetch::scan_cache_have();
    let mut detail: Option<Diagnostic> = None;
    match crate::fetch::resolve_registry_package(
        &pkg,
        &requirement,
        default_ref,
        &merged,
        pinned.clone(),
        &have,
        Some(&anchor),
    ) {
        Ok((dep_root, dep_cfg, _)) => {
            ensure_target_capabilities(&dep_cfg.name, &dep_cfg)?;
            if let Ok(target) =
                resolve_subpath_target(&dep_root, sub.as_deref(), &dep_cfg, &pkg, source)
            {
                set_std_overlay(&virtual_path, &target);
                return Ok((virtual_path, None, meta));
            }
        }
        Err(e) => {
            detail = Some(e);
        }
    }
    clear_std_overlay(&virtual_path);
    if crate::stdvfs::std_source_result(rest)?.is_some() {
        return Ok((virtual_path, None, meta));
    }
    Err(match detail {
        Some(e) => std_fetch_error(source, &base, &e.message),
        None => std_cache_miss_error(source, &base),
    })
}

fn std_ctx_for(
    from: &Path,
    pkg: &str,
) -> (
    Option<RegistryConfig>,
    BTreeMap<String, RegistryConfig>,
    Option<String>,
    Option<String>,
) {
    let (env_default, env_overrides) = crate::stdlib_seed::std_registry_from_env();
    let ctx = package_ctx_of(from).ok().flatten();
    let Some((proj_root, cfg)) = ctx else {
        return (env_default, env_overrides, None, None);
    };
    let default = cfg.registry.clone().or(env_default);
    let mut merged = env_overrides;
    for (k, v) in &cfg.registries {
        merged.entry(k.clone()).or_insert_with(|| v.clone());
    }
    let explicit = match cfg.dependencies.get(pkg) {
        Some(crate::project::DependencySpec::Alias { .. }) => {
            let scope_root =
                project::find_workspace_root(&proj_root).unwrap_or_else(|| proj_root.clone());
            match resolve_alias_spec(&scope_root, &cfg, pkg, &mut Vec::new()) {
                Ok((_, crate::project::DependencySpec::Semver { version, .. })) => Some(version),
                _ => None,
            }
        }
        Some(crate::project::DependencySpec::Semver { version, .. }) => Some(version.clone()),
        _ => None,
    };
    let scope_root = project::find_workspace_root(&proj_root).unwrap_or(proj_root);
    let locked = locked_registry_version(&scope_root, pkg);
    (default, merged, explicit, locked)
}

fn std_vendor_anchor(from: &Path) -> PathBuf {
    let root = package_ctx_of(from)
        .ok()
        .flatten()
        .map(|(root, _)| root)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    crate::fetch::cache_anchor(&root)
}

pub(crate) fn exact_version(range: &str) -> Option<String> {
    let r = range.trim();
    if r.is_empty() || r == "*" || r == "latest" {
        return None;
    }
    if r.starts_with(['^', '~', '>', '<', '=']) {
        return None;
    }
    let (core, _) = match r.split_once('-') {
        Some((c, _)) => (c, true),
        None => (r, false),
    };
    let mut parts = core.split('.');
    let ok = parts.clone().count() == 3
        && parts.all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
    if ok {
        Some(r.to_string())
    } else {
        None
    }
}

fn std_project_ctx() -> Result<Option<(PathBuf, Arc<ProjectConfig>)>, Diagnostic> {
    let Ok(cwd) = std::env::current_dir() else {
        return Ok(None);
    };
    let Some(root) = project::find_project_root(&cwd) else {
        return Ok(None);
    };
    Ok(ProjectConfig::load_from_dir(&root)?.map(|cfg| (root, cfg)))
}

/// Whether loading a `@std` package source applies the active target's
/// capability gate.
///
/// Compilation imports must use `Target`: importing a package whose
/// capabilities the target lacks is `E108`. Metadata readers that only
/// parse and document every package use `Metadata`, because a doc build
/// has no target program and must see `@std/uefi` and `@std/wasi` on a
/// host. Never use `Metadata` from `ModuleGraph` or any other build path.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StdGating {
    Target,
    Metadata,
}

pub fn load_std_module_source(rest: &str) -> Result<String, Diagnostic> {
    load_std_module_source_with(rest, StdGating::Target)
}

/// Load a `@std` package source for documentation or another metadata
/// reader. No target capability check runs, because nothing is compiled.
pub fn load_std_module_source_ungated(rest: &str) -> Result<String, Diagnostic> {
    load_std_module_source_with(rest, StdGating::Metadata)
}

fn load_std_module_source_with(rest: &str, gating: StdGating) -> Result<String, Diagnostic> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    load_std_module_source_at(&cwd.join("__inline__.rnx"), rest, gating)
}

fn load_std_module_source_at(
    from: &Path,
    rest: &str,
    gating: StdGating,
) -> Result<String, Diagnostic> {
    let target_gated = gating == StdGating::Target;
    let rest = crate::stdvfs::normalize_rest(rest);
    if rest.is_empty() {
        return Err(
            Diagnostic::new(Code::E108, "cannot resolve module `@std`")
                .with_hint("use `@std/<module>`, e.g. `@std/time`"),
        );
    }
    let top = rest.split('/').next().unwrap_or(rest.as_str());
    let pkg = format!("@std/{top}");
    let source = format!("@std/{rest}");
    if let Some((proj_root, cfg)) = package_ctx_of(from)?
        && matches!(
            cfg.dependencies.get(&pkg),
            Some(crate::project::DependencySpec::Alias { .. })
        )
    {
        let scope_root =
            project::find_workspace_root(&proj_root).unwrap_or_else(|| proj_root.clone());
        let (real, resolved) = resolve_alias_spec(&scope_root, &cfg, &pkg, &mut Vec::new())?;
        let (dep_root, dep_cfg, _) =
            resolve_dep_source(&proj_root, &cfg, &pkg, &real, &resolved)?;
        let sub = rest.split_once('/').map(|(_, s)| s);
        let target = resolve_subpath_target(&dep_root, sub, &dep_cfg, &pkg, &source)?;
        return std::fs::read_to_string(&target).map_err(|e| {
            Diagnostic::new(
                Code::E108,
                format!("cannot read `{}`: {e}", target.display()),
            )
        });
    }
    if rest == "prelude"
        && let Some(spec) = target_prelude_override()
    {
        if is_std_spec(&spec) {
            let target_rest = std_rest(&spec);
            if !target_rest.is_empty() {
                return load_std_module_source_at(from, target_rest, gating);
            }
        } else {
            let (target, _, _) = resolve_package(from, &spec)?;
            return std::fs::read_to_string(&target).map_err(|e| {
                Diagnostic::new(
                    Code::E108,
                    format!("cannot read `{}`: {e}", target.display()),
                )
            });
        }
    }
    if let Some(src) = crate::stdvfs::get(&rest) {
        return Ok(src);
    }
    if cfg!(target_arch = "wasm32") {
        if let Some(src) = crate::stdvfs::std_source_result(&rest)? {
            return Ok(src);
        }
        return Err(playground_std_error(&format!("@std/{rest}")));
    }
    if !crate::stdvfs::is_known_module(&rest) {
        return Err(Diagnostic::new(
            Code::E108,
            format!("unknown standard library module `@std/{rest}`"),
        ));
    }
    let (default, overrides) = crate::stdlib_seed::std_registry_from_env();
    let base = crate::fetch::registry_base_for(&pkg, default.as_ref(), &overrides);
    let anchor = std_vendor_anchor(Path::new("."));
    let version = crate::stdlib_seed::unpinned_std_version_for(Some(&anchor), &pkg);
    let have = crate::fetch::scan_cache_have();
    if let Some((dir, cfg, _)) =
        crate::fetch::resolve_local_override(&pkg, &version, Some(&version), &anchor)?
    {
        if target_gated {
            ensure_target_capabilities(&cfg.name, &cfg)?;
        }
        let sub = rest.split_once('/').map(|(_, s)| s.to_string());
        let source = format!("@std/{rest}");
        let target =
            resolve_subpath_target(&dir, sub.as_deref(), &cfg, &pkg, &source)?;
        return std::fs::read_to_string(&target).map_err(|e| {
            Diagnostic::new(
                Code::E108,
                format!("cannot read `{}`: {e}", target.display()),
            )
        });
    }
    if let Some(src) = crate::stdvfs::std_source_result(&rest)? {
        return Ok(src);
    }
    match crate::fetch::resolve_registry_package(
        &pkg,
        &version,
        default.as_ref(),
        &overrides,
        Some(version.clone()),
        &have,
        Some(&anchor),
    ) {
        Ok((dir, cfg, _)) => {
            // The resolved directory is authoritative: it may be the
            // project-local cache (`rnx download --local`), which the
            // global VFS read below cannot see.
            if target_gated {
                ensure_target_capabilities(&cfg.name, &cfg)?;
            }
            let sub = rest.split_once('/').map(|(_, s)| s.to_string());
            if let Ok(target) = resolve_subpath_target(&dir, sub.as_deref(), &cfg, &pkg, &format!("@std/{rest}"))
                && let Ok(src) = std::fs::read_to_string(&target)
            {
                return Ok(src);
            }
            crate::stdvfs::std_source_result(&rest)?
                .ok_or_else(|| std_cache_miss_error(&format!("@std/{rest}"), &base))
        }
        Err(e) => Err(std_fetch_error(&format!("@std/{rest}"), &base, &e.message)),
    }
}

fn playground_std_error(source: &str) -> Diagnostic {
    Diagnostic::new(
        Code::E108,
        format!("standard library module `{source}` is not preloaded in the playground engine"),
    )
    .with_hint("the playground preloads `@std/prelude` at engine download and fetches other `@std/*` modules from the same-domain registry before checking")
}

fn std_fetch_error(source: &str, base: &str, detail: &str) -> Diagnostic {
    Diagnostic::new(
        Code::E113,
        format!("cannot resolve `{source}` from registry `{base}`: {detail}"),
    )
    .with_hint("run `rnx download` to seed the cache (or `rnx doctor --repair-std` to repair it)")
}

fn std_cache_miss_error(source: &str, base: &str) -> Diagnostic {
    Diagnostic::new(
        Code::E113,
        format!("cannot resolve `{source}`: stdlib cache is empty and registry `{base}` is unreachable"),
    )
    .with_hint("run `rnx download` to seed the cache (or `rnx doctor --repair-std` to repair it)")
}

fn std_cache_registry() -> String {
    crate::stdlib_seed::read_std_pin()
        .map(|pin| pin.registry)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| crate::fetch::expand_registry_base(""))
}

static STD_OVERLAY: std::sync::Mutex<BTreeMap<PathBuf, PathBuf>> =
    std::sync::Mutex::new(BTreeMap::new());

fn set_std_overlay(virtual_path: &Path, real_path: &Path) {
    let mut overlay = STD_OVERLAY.lock().unwrap_or_else(|e| e.into_inner());
    overlay.insert(virtual_path.to_path_buf(), real_path.to_path_buf());
}

fn clear_std_overlay(virtual_path: &Path) {
    let mut overlay = STD_OVERLAY.lock().unwrap_or_else(|e| e.into_inner());
    overlay.remove(virtual_path);
}

#[cfg(test)]
fn std_overlay_get(virtual_path: &Path) -> Option<PathBuf> {
    STD_OVERLAY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(virtual_path)
        .cloned()
}

#[cfg(test)]
pub fn clear_std_overlays() {
    STD_OVERLAY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

fn virtual_source_path(file: &Path) -> Option<PathBuf> {
    let text = file.to_string_lossy();
    let rest = text.strip_prefix(STD_SCOPE)?;
    let (top, sub) = match rest.split_once('/') {
        Some((top, sub)) => (top, Some(sub)),
        None => (rest, None),
    };
    let pkg = format!("@std/{top}");
    let (dir, cfg) = virtual_package_ctx(file).ok().flatten()?;
    resolve_subpath_target(&dir, sub, &cfg, &pkg, &text).ok()
}

fn resolve_relative(from: &Path, source: &str) -> Result<(PathBuf, Option<PathBuf>), Diagnostic> {
    let origin = if is_virtual(from) {
        virtual_source_path(from).unwrap_or_else(|| from.to_path_buf())
    } else {
        from.to_path_buf()
    };
    let base = origin.parent().unwrap_or(Path::new(".")).join(source);
    let mut probed: Vec<PathBuf> = Vec::new();
    if base.extension().is_some() {
        probed.push(base.clone());
    } else {
        probed.push(base.with_extension("rnx"));
        probed.push(base.join("mod.rnx"));
        probed.push(base.join("index.rnx"));
    }
    for candidate in &probed {
        if project_has(candidate) {
            return Ok((normalize_mount(candidate), None));
        }
    }
    for candidate in &probed {
        if let Ok(target) = std::fs::canonicalize(candidate) {
            return Ok((target, None));
        }
    }
    let listed = probed
        .iter()
        .map(|p| format!("`{}`", p.display()))
        .collect::<Vec<_>>()
        .join(", ");
    Err(Diagnostic::new(
        Code::E108,
        format!("cannot resolve module `{source}`: tried {listed}"),
    ))
}

fn split_package_spec(source: &str) -> (String, Option<String>) {
    let mut parts = source.split('/');
    if source.starts_with('@') {
        let scope = parts.next().unwrap_or("");
        let name = parts.next().unwrap_or("");
        if name.is_empty() {
            return (source.to_string(), None);
        }
        let pkg = format!("{scope}/{name}");
        let rest: Vec<&str> = parts.collect();
        if rest.is_empty() {
            (pkg, None)
        } else {
            (pkg, Some(rest.join("/")))
        }
    } else {
        let name = parts.next().unwrap_or("");
        let rest: Vec<&str> = parts.collect();
        if rest.is_empty() {
            (name.to_string(), None)
        } else {
            (name.to_string(), Some(rest.join("/")))
        }
    }
}

fn valid_subpath(s: &str) -> bool {
    !s.is_empty()
        && s.split('/').all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

fn resolve_package(
    from: &Path,
    source: &str,
) -> Result<(PathBuf, Option<PathBuf>, Option<(String, String)>), Diagnostic> {
    let (pkg, sub) = split_package_spec(source);
    if pkg.is_empty() || pkg == "@" {
        return Err(Diagnostic::new(Code::E108, format!("cannot resolve module `{source}`")));
    }
    let unknown = || Diagnostic::new(Code::E108, format!("unknown package dependency `{pkg}`"));
    let (proj_root, cfg) = package_ctx_of(from)?.ok_or_else(unknown)?;
    let scope_root = project::find_workspace_root(&proj_root).unwrap_or_else(|| proj_root.clone());
    let (real_pkg, dep_root, dep_cfg, kind) =
        match effective_dep_spec(&scope_root, &cfg, &pkg)? {
            Some((real_pkg, spec)) => {
                let (dep_root, dep_cfg, kind) =
                    resolve_dep_source(&proj_root, &cfg, &pkg, &real_pkg, &spec)?;
                (real_pkg, dep_root, dep_cfg, kind)
            }
            None => {
                let (dep_root, dep_cfg) = workspace_sibling(&proj_root, &pkg)?.ok_or_else(|| {
                    Diagnostic::new(Code::E108, format!("unknown package dependency `{pkg}`"))
                })?;
                (
                    pkg.clone(),
                    dep_root,
                    dep_cfg,
                    crate::depcache::KIND_WORKSPACE.to_string(),
                )
            }
        };
    ensure_target_capabilities(&dep_cfg.name, &dep_cfg)?;
    let target = resolve_subpath_target(&dep_root, sub.as_deref(), &dep_cfg, &pkg, source)?;
    Ok((target, Some(dep_root), Some((real_pkg, kind))))
}

fn ensure_target_capabilities(pkg: &str, cfg: &ProjectConfig) -> Result<(), Diagnostic> {
    let target = sysroot::target::active_target();
    for name in &cfg.capabilities {
        let capability = name.parse::<sysroot::target::Capability>().map_err(|e| {
            Diagnostic::new(
                Code::E108,
                format!("package `{pkg}` declares {e}"),
            )
        })?;
        for facility in capability.facilities() {
            if !target.facilities.contains(facility) {
                return Err(Diagnostic::new(
                    Code::E108,
                    format!(
                        "package `{pkg}` requires capability `{name}` (facility `{}`) but target `{}` does not provide it",
                        facility.as_str(),
                        target.triple
                    ),
                )
                .with_hint("remove the import, choose a target that provides the facility, or use a prelude that omits the package"));
            }
        }
    }
    Ok(())
}

fn resolve_dep_source(
    proj_root: &Path,
    cfg: &ProjectConfig,
    requested: &str,
    real_pkg: &str,
    spec: &crate::project::DependencySpec,
) -> Result<(PathBuf, Arc<ProjectConfig>, String), Diagnostic> {
    let scope_root =
        project::find_workspace_root(proj_root).unwrap_or_else(|| proj_root.to_path_buf());
    match spec {
        crate::project::DependencySpec::Path { path, .. } => {
            let dep_root = std::fs::canonicalize(proj_root.join(path)).map_err(|_| {
                Diagnostic::new(Code::E108, format!("cannot resolve package `{requested}`"))
            })?;
            let dep_cfg = ProjectConfig::load_from_dir(&dep_root)?.ok_or_else(|| {
                Diagnostic::new(
                    Code::E108,
                    format!("package `{requested}` has no Project.config"),
                )
            })?;
            ensure_target_capabilities(&dep_cfg.name, &dep_cfg)?;
            Ok((dep_root, dep_cfg, crate::depcache::KIND_PATH.to_string()))
        }
        crate::project::DependencySpec::Git { git, rev, .. } => {
            let anchor = crate::fetch::cache_anchor(proj_root);
            let dep_root = crate::fetch::resolve_git_dep(&anchor, real_pkg, git, rev)?;
            let dep_cfg = ProjectConfig::load_from_dir(&dep_root)?.ok_or_else(|| {
                Diagnostic::new(
                    Code::E108,
                    format!("package `{requested}` has no Project.config"),
                )
            })?;
            ensure_target_capabilities(&dep_cfg.name, &dep_cfg)?;
            Ok((dep_root, dep_cfg, crate::depcache::KIND_GIT.to_string()))
        }
        crate::project::DependencySpec::Semver { version, .. } => {
            let pinned = locked_registry_version(&scope_root, real_pkg);
            if pinned.is_none() && exact_version(version).is_none() {
                return Err(Diagnostic::new(
                    Code::E115,
                    format!(
                        "package `{requested}` declares floating range `{version}` with no locked version; run `rnx lock` to pin it"
                    ),
                )
                .with_hint("run `rnx lock` to pin every registry dependency, then build again"));
            }
            let have = crate::fetch::scan_cache_have();
            let anchor = crate::fetch::cache_anchor(proj_root);
            let (dep_root, dep_cfg, _) = crate::fetch::resolve_registry_package(
                real_pkg,
                version,
                cfg.registry.as_ref(),
                &cfg.registries,
                pinned,
                &have,
                Some(&anchor),
            )?;
            ensure_target_capabilities(&dep_cfg.name, &dep_cfg)?;
            Ok((dep_root, dep_cfg, crate::depcache::KIND_SEMVER.to_string()))
        }
        crate::project::DependencySpec::Url { url, .. } => Err(Diagnostic::new(
            Code::E108,
            format!(
                "cannot resolve package `{requested}`: tarball `{url}` fetch is not implemented yet"
            ),
        )),
        crate::project::DependencySpec::Native { lib, .. } => Err(Diagnostic::new(
            Code::E108,
            format!(
                "cannot import native system dependency `{requested}` (`{lib}`) as a module; call it with `from native \"{lib}\"`"
            ),
        )),
        crate::project::DependencySpec::Rust { .. } => {
            let consumer_root = std::env::current_dir()
                .ok()
                .and_then(|cwd| project::find_project_root(&cwd));
            let vendor_root = std::env::var(crate::fetch::LOCAL_VENDOR_ENV)
                .ok()
                .filter(|v| !v.trim().is_empty())
                .map(PathBuf::from);
            let path = consumer_root.as_ref()
                .and_then(|root| crate::rustdep::rustdoc::wrapper_path(root, requested))
                .or_else(|| crate::rustdep::rustdoc::wrapper_path(&scope_root, requested))
                .or_else(|| crate::rustdep::rustdoc::wrapper_path(&proj_root, requested))
                .or_else(|| vendor_root.as_ref()
                    .and_then(|root| crate::rustdep::rustdoc::wrapper_path(root, requested)))
                .ok_or_else(|| {
                    Diagnostic::new(
                        Code::E108,
                        format!("no generated wrapper for rust dependency `{requested}`"),
                    )
                    .with_hint("run `rnx lock` or `rnx build` first to generate the Rust bridge wrappers")
                })?;
            let dir = path.parent().unwrap_or_else(|| proj_root.as_ref()).to_path_buf();
            let file = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let generated = ProjectConfig {
                name: requested.to_string(),
                version: "0.0.0".to_string(),
                description: String::new(),
                engine: String::new(),
                targets: Vec::new(),
                capabilities: Vec::new(),
                profiles: Default::default(),
                entries: Entries { main: file, ..Default::default() },
                registry: None,
                registries: BTreeMap::new(),
                dependencies: BTreeMap::new(),
                permissions: None,
                keywords: Vec::new(),
                artifacts: None,
                rust_bridge_artifacts: None,
                shims: None,
                license: None,
                native_pins: BTreeMap::new(),
                patch: None,
                tasks: BTreeMap::new(),
                bindgen: None,
            };
            Ok((dir, Arc::new(generated), "rust".to_string()))
        }
        crate::project::DependencySpec::Alias { .. } => Err(Diagnostic::new(
            Code::E108,
            format!("cannot resolve package `{requested}`: unresolved alias"),
        )),
    }
}

fn resolve_subpath_target(
    dep_root: &Path,
    sub: Option<&str>,
    dep_cfg: &ProjectConfig,
    pkg: &str,
    source: &str,
) -> Result<PathBuf, Diagnostic> {
    let target = match sub {
        None => {
            let mut candidates = vec![
                dep_cfg.main_path(&dep_root),
                dep_root.join(&dep_cfg.entries.main),
            ];
            if let Some(lib) = dep_cfg.lib_path(&dep_root) {
                candidates.push(lib);
            }
            if let Some(lib) = dep_cfg.entries.lib.as_ref() {
                candidates.push(dep_root.join(lib));
            }
            match candidates.into_iter().find(|p| p.is_file()) {
                Some(path) => path,
                None => {
                    return Err(Diagnostic::new(
                        Code::E108,
                        format!(
                            "package `{pkg}` entries.main `{}` not found and lib fallback `{}` not found",
                            dep_cfg.entries.main,
                            dep_cfg.entries.lib.as_deref().unwrap_or(""),
                        ),
                    ));
                }
            }
        }
        Some(s) => {
            if !valid_subpath(&s) {
                return Err(Diagnostic::new(
                    Code::E108,
                    format!("cannot resolve module `{source}`"),
                ));
            }
            let base = dep_root.join("src");
            let scoped = dep_root.join(pkg);
            let mut probed: Vec<PathBuf> = Vec::new();
            if s.ends_with(".rnx") {
                probed.push(base.join(&s));
                probed.push(scoped.join(&s));
            } else {
                probed.push(base.join(format!("{s}.rnx")));
                probed.push(base.join(&s).join("mod.rnx"));
                probed.push(base.join(&s).join("index.rnx"));
                probed.push(scoped.join(format!("{s}.rnx")));
                probed.push(scoped.join(&s).join("mod.rnx"));
                probed.push(scoped.join(&s).join("index.rnx"));
                probed.push(dep_root.join(format!("{s}.rnx")));
                probed.push(dep_root.join(&s).join("lib.rnx"));
                probed.push(dep_root.join(&s).join("mod.rnx"));
            }
            let mut resolved = None;
            for candidate in &probed {
                if let Ok(target) = std::fs::canonicalize(candidate)
                    && target.starts_with(&dep_root)
                {
                    resolved = Some(target);
                    break;
                }
            }
            resolved.ok_or_else(|| {
                Diagnostic::new(Code::E108, format!("cannot resolve module `{source}`"))
            })?
        }
    };
    let target = std::fs::canonicalize(&target)
        .map_err(|_| Diagnostic::new(Code::E108, format!("cannot resolve module `{source}`")))?;
    if !target.starts_with(dep_root) {
        return Err(Diagnostic::new(Code::E108, format!("cannot resolve module `{source}`")));
    }
    Ok(target)
}

pub(crate) fn locked_registry_version(scope_root: &Path, pkg: &str) -> Option<String> {
    let lock = crate::deplock::ProjectDepLock::load(scope_root).ok()??;
    let entry = lock.packages.iter().find(|p| p.name == pkg)?;
    let rest = entry.source.strip_prefix("registry:")?;
    let (full, version) = rest.rsplit_once('@')?;
    if full == pkg && !version.is_empty() {
        Some(version.to_string())
    } else {
        None
    }
}

const ALIAS_CHAIN_LIMIT: usize = 16;

fn alias_chain_text(seen: &[String], tail: &str) -> String {
    let mut parts: Vec<&str> = seen.iter().map(String::as_str).collect();
    parts.push(tail);
    parts.join(" -> ")
}

fn locked_alias_version(scope_root: &Path, alias_name: &str, package: &str) -> Option<String> {
    let lock = crate::deplock::ProjectDepLock::load(scope_root).ok()??;
    let entry = lock.packages.iter().find(|p| p.name == alias_name)?;
    if let Some(target) = entry.alias.as_deref()
        && target != package
    {
        return None;
    }
    let rest = entry.source.strip_prefix("registry:")?;
    let (full, version) = rest.rsplit_once('@')?;
    if full == package && !version.is_empty() {
        Some(version.to_string())
    } else {
        None
    }
}

pub fn resolve_alias_spec(
    scope_root: &Path,
    cfg: &ProjectConfig,
    name: &str,
    seen: &mut Vec<String>,
) -> Result<(String, crate::project::DependencySpec), Diagnostic> {
    if seen.iter().any(|n| n == name) {
        return Err(Diagnostic::new(
            Code::E108,
            format!("dependency alias cycle: {}", alias_chain_text(seen, name)),
        ));
    }
    if seen.len() >= ALIAS_CHAIN_LIMIT {
        return Err(Diagnostic::new(
            Code::E108,
            format!(
                "dependency alias chain exceeds {ALIAS_CHAIN_LIMIT} links: {}",
                alias_chain_text(seen, name)
            ),
        ));
    }
    let spec = cfg.dependencies.get(name).ok_or_else(|| {
        Diagnostic::new(Code::E108, format!("unknown package dependency `{name}`"))
    })?;
    let crate::project::DependencySpec::Alias { package, version } = spec else {
        return Ok((name.to_string(), spec.clone()));
    };
    seen.push(name.to_string());
    let result = if cfg.dependencies.contains_key(package.as_str()) {
        resolve_alias_spec(scope_root, cfg, package, seen)
    } else if let Some(range) = version {
        Ok((
            package.clone(),
            crate::project::DependencySpec::Semver {
                version: range.clone(),
                link: crate::license::LinkPreference::Auto,
            },
        ))
    } else if let Some(locked) = locked_alias_version(scope_root, name, package) {
        Ok((
            package.clone(),
            crate::project::DependencySpec::Semver {
                version: locked,
                link: crate::license::LinkPreference::Auto,
            },
        ))
    } else {
        Err(Diagnostic::new(
            Code::E115,
            format!(
                "dependency alias `{name}` targets `{package}`, which is not declared in `dependencies` and has no locked version"
            ),
        )
        .with_hint("add `version` to the alias or run `rnx lock` to pin it"))
    };
    seen.pop();
    result
}

fn effective_dep_spec(
    scope_root: &Path,
    cfg: &ProjectConfig,
    name: &str,
) -> Result<Option<(String, crate::project::DependencySpec)>, Diagnostic> {
    match cfg.dependencies.get(name) {
        Some(crate::project::DependencySpec::Alias { .. }) => {
            resolve_alias_spec(scope_root, cfg, name, &mut Vec::new()).map(Some)
        }
        Some(spec) => Ok(Some((name.to_string(), spec.clone()))),
        None => Ok(None),
    }
}

fn workspace_sibling(
    proj_root: &Path,
    pkg: &str,
) -> Result<Option<(PathBuf, Arc<ProjectConfig>)>, Diagnostic> {
    let ws_root = match project::find_workspace_root_strict(proj_root) {
        Some(r) => r,
        None => return Ok(None),
    };
    let manifest = project::load_manifest(&ws_root)?.ok_or_else(|| {
        Diagnostic::new(Code::E108, format!("cannot read workspace `{}`", ws_root.display()))
    })?;
    let ws = match manifest.workspace {
        Some(w) => w,
        None => return Ok(None),
    };
    let members = project::resolve_workspace_members(&ws_root, &ws)?;
    Ok(members.get(pkg).map(|(dir, cfg)| (dir.clone(), cfg.clone())))
}

fn std_overlay_lookup(path: &Path) -> Option<PathBuf> {
    STD_OVERLAY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(path)
        .cloned()
}

fn dep_spec_string(spec: &crate::project::DependencySpec) -> String {
    match spec {
        crate::project::DependencySpec::Semver { version, link, .. } => format!("semver:{version}:{}", link.as_str()),
        crate::project::DependencySpec::Path { path, link, .. } => format!("path:{}:{}", path.display(), link.as_str()),
        crate::project::DependencySpec::Git { git, rev, link, .. } => format!("git:{git}@{rev}:{}", link.as_str()),
        crate::project::DependencySpec::Url { version, url, checksum, link, .. } => {
            format!("url:{url}@{version}:{}:{}", checksum.as_deref().unwrap_or(""), link.as_str())
        }
        crate::project::DependencySpec::Native { lib, system, path, version, from, link, .. } => format!(
            "native:{lib}:{system}:{}:{}:{}:{}",
            path.as_ref().map(|p| p.display().to_string()).unwrap_or_default(),
            version.as_deref().unwrap_or_default(),
            from.as_deref().unwrap_or_default(),
            link.as_str()
        ),
        crate::project::DependencySpec::Alias { package, version } => {
            format!("alias:{package}@{}", version.as_deref().unwrap_or("*"))
        }
        crate::project::DependencySpec::Rust { source, version, features, default_features, .. } => {
            format!(
                "rust:{}:{}:{}:{}",
                source.describe(),
                version.as_deref().unwrap_or(""),
                features.join(","),
                default_features
            )
        }
    }
}

fn dep_scope_root(entry_root: &Path) -> PathBuf {
    project::find_workspace_root(entry_root).unwrap_or_else(|| entry_root.to_path_buf())
}

fn dep_entry_snapshot(
    entry_root: &Path,
) -> Option<(Arc<ProjectConfig>, Vec<u8>, Vec<u8>, Vec<u8>)> {
    let entry_cfg = ProjectConfig::load_from_dir(entry_root).ok()??;
    let entry_raw =
        std::fs::read(entry_root.join(project::MANIFEST_FILE)).unwrap_or_default();
    let scope_root = dep_scope_root(entry_root);
    let scope_raw = if scope_root == *entry_root {
        entry_raw.clone()
    } else {
        std::fs::read(scope_root.join(project::MANIFEST_FILE)).unwrap_or_default()
    };
    let lock_raw = std::fs::read(scope_root.join(crate::deplock::LOCK_FILE)).unwrap_or_default();
    Some((entry_cfg, entry_raw, scope_raw, lock_raw))
}

fn dep_set_hex(
    entry_raw: &[u8],
    scope_raw: &[u8],
    lock_raw: &[u8],
    dep_cfg_raw: &[u8],
    dep_subs: &[String],
) -> String {
    let mut parts = vec![
        format!("entry={}", crate::depcache::hex_bytes(entry_raw)),
        format!("scope={}", crate::depcache::hex_bytes(scope_raw)),
        format!("lock={}", crate::depcache::hex_bytes(lock_raw)),
        format!("dep={}", crate::depcache::hex_bytes(dep_cfg_raw)),
    ];
    for s in dep_subs {
        parts.push(format!("sub={s}"));
    }
    crate::depcache::dep_set_digest_hex(&parts)
}

fn dep_sub_specs(cfg: &ProjectConfig) -> Vec<String> {
    cfg.dependencies
        .iter()
        .map(|(n, s)| format!("{n}={}", dep_spec_string(s)))
        .collect()
}

fn vendored_dep_version(kind: &str, pkg: &str, entry_root: &Path) -> Option<String> {
    use crate::depcache::{KIND_SEMVER, KIND_STD};
    if kind != KIND_SEMVER && kind != KIND_STD {
        return None;
    }
    let anchor = crate::fetch::cache_anchor(entry_root);
    let dir = crate::fetch::local_override_dir(pkg, &anchor)?;
    let cfg = ProjectConfig::load_from_dir(&dir).ok()??;
    (cfg.name == pkg).then(|| cfg.version.clone())
}

fn dep_version_key(
    kind: &str,
    pkg: &str,
    entry_root: &Path,
    entry_cfg: &ProjectConfig,
    dep_cfg: Option<&ProjectConfig>,
) -> Option<String> {
    use crate::depcache::*;
    if kind == KIND_PATH || kind == KIND_WORKSPACE {
        return dep_cfg.map(|c| c.version.clone());
    }
    if kind == KIND_GIT {
        return match entry_cfg.dependencies.get(pkg) {
            Some(crate::project::DependencySpec::Git { rev, .. }) => Some(rev.clone()),
            _ => None,
        };
    }
    if kind == KIND_SEMVER {
        if let Some(vendored) = vendored_dep_version(kind, pkg, entry_root) {
            return Some(vendored);
        }
        let requirement = match entry_cfg.dependencies.get(pkg) {
            Some(crate::project::DependencySpec::Semver { version, .. }) => version.clone(),
            _ => return None,
        };
        let scope_root = dep_scope_root(entry_root);
        if let Some(locked) = locked_registry_version(&scope_root, pkg) {
            return Some(locked);
        }
        return exact_version(&requirement);
    }
    if kind == KIND_STD {
        if let Some(vendored) = vendored_dep_version(kind, pkg, entry_root) {
            return Some(vendored);
        }
        let scope_root = dep_scope_root(entry_root);
        if let Some(locked) = locked_registry_version(&scope_root, pkg) {
            return Some(locked);
        }
        let explicit = match entry_cfg.dependencies.get(pkg) {
            Some(crate::project::DependencySpec::Semver { version, .. }) => Some(version.clone()),
            _ => None,
        };
        let pin_ver = crate::stdlib_seed::read_std_pin()
            .and_then(|pin| pin.packages.get(pkg).cloned());
        let requirement = explicit
            .or(pin_ver)
            .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
        return exact_version(&requirement)
            .or_else(|| Some(requirement));
    }
    None
}

fn dep_expected_spec(
    kind: &str,
    pkg: &str,
    entry_cfg: &ProjectConfig,
) -> Option<String> {
    use crate::depcache::*;
    if kind == KIND_STD {
        let top = pkg.strip_prefix("@std/")?;
        if top.is_empty() || top.contains('/') || !crate::stdvfs::is_known_module(top) {
            return None;
        }
        return Some("std".to_string());
    }
    if kind == KIND_WORKSPACE {
        return Some("workspace".to_string());
    }
    entry_cfg.dependencies.get(pkg).map(dep_spec_string)
}

fn dep_expected_root(
    kind: &str,
    pkg: &str,
    entry_root: &Path,
    entry_cfg: &ProjectConfig,
    version_key: &str,
) -> Option<PathBuf> {
    use crate::depcache::*;
    if kind == KIND_PATH {
        let crate::project::DependencySpec::Path { path, .. } = entry_cfg.dependencies.get(pkg)?
        else {
            return None;
        };
        return std::fs::canonicalize(entry_root.join(path)).ok();
    }
    if kind == KIND_GIT {
        let crate::project::DependencySpec::Git { rev, .. } = entry_cfg.dependencies.get(pkg)?
        else {
            return None;
        };
        let anchor = crate::fetch::cache_anchor(entry_root);
        let vendor = anchor.join(crate::fetch::VENDOR_DIR).join(pkg);
        if vendor.join(crate::project::MANIFEST_FILE).is_file() {
            return std::fs::canonicalize(&vendor).ok();
        }
        let dir = anchor
            .join(".rnx-cache")
            .join("cache")
            .join("git")
            .join(format!("{pkg}-{}", crate::fetch::short_rev(rev)));
        return std::fs::canonicalize(&dir).ok();
    }
    if kind == KIND_SEMVER {
        let anchor = crate::fetch::cache_anchor(entry_root);
        if let Some(dir) = crate::fetch::local_override_dir(pkg, &anchor) {
            return std::fs::canonicalize(&dir).ok();
        }
        let base = crate::fetch::registry_base_for(
            pkg,
            entry_cfg.registry.as_ref(),
            &entry_cfg.registries,
        );
        let dir = crate::fetch::find_cached_package_dir(&base, pkg, version_key)?;
        return std::fs::canonicalize(&dir).ok();
    }
    if kind == KIND_WORKSPACE {
        let ws_root = project::find_workspace_root_strict(entry_root)?;
        let manifest = project::load_manifest(&ws_root).ok()??;
        let members = project::resolve_workspace_members(&ws_root, &manifest.workspace?).ok()?;
        let (member_root, _) = members.get(pkg)?;
        return std::fs::canonicalize(member_root).ok();
    }
    None
}

fn dep_expected_base(
    kind: &str,
    pkg: &str,
    entry_root: &Path,
    entry_cfg: &ProjectConfig,
) -> String {
    use crate::depcache::*;
    if kind == KIND_SEMVER {
        return crate::fetch::registry_base_for(
            pkg,
            entry_cfg.registry.as_ref(),
            &entry_cfg.registries,
        );
    }
    if kind == KIND_STD {
        let from = entry_cfg.main_path(entry_root);
        let (default_owned, owned_overrides, _, _) = std_ctx_for(&from, pkg);
        return crate::fetch::registry_base_for(
            pkg,
            default_owned.as_ref(),
            &owned_overrides,
        );
    }
    String::new()
}

fn dep_git_commit(root: &Path) -> Option<String> {
    let text = std::fs::read_to_string(root.join(".rnx-fetch")).ok()?;
    text.lines().nth(2).map(|s| s.trim().to_string())
}

fn collect_dep_products(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > 4 {
        return;
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.file_type().is_dir() {
            collect_dep_products(&path, out, depth + 1);
        } else if meta.file_type().is_file()
            && path.file_name().is_some_and(|n| n == crate::depcache::PRODUCT_FILE)
        {
            out.push(path);
        }
    }
}

fn dep_restore_for_entry(entry_root: Option<&PathBuf>, build_gen: u64) {
    let Some(entry_root) = entry_root else { return };
    let Some((entry_cfg, entry_raw, scope_raw, lock_raw)) = dep_entry_snapshot(entry_root) else {
        return;
    };
    let toolchain = crate::depcache::dep_toolchain_hash(None);
    let mut products = Vec::new();
    collect_dep_products(&crate::cache::project_deps_dir(entry_root), &mut products, 0);
    products.sort();
    let mut restored: BTreeSet<(String, String)> = BTreeSet::new();
    for path in products {
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(_) => continue,
        };
        let Some(product) = crate::depcache::decode_product(&bytes) else {
            continue;
        };
        if validate_dep_product(
            &product,
            entry_root,
            &entry_cfg,
            &entry_raw,
            &scope_raw,
            &lock_raw,
            &toolchain,
            build_gen,
        ) {
            restored.insert((product.pkg.clone(), product.kind.clone()));
        }
    }
    dep_restore_global(
        entry_root,
        &entry_cfg,
        &entry_raw,
        &scope_raw,
        &lock_raw,
        &toolchain,
        build_gen,
        &mut restored,
    );
}

fn dep_kind_for_spec(name: &str, spec: &crate::project::DependencySpec) -> Option<&'static str> {
    use crate::depcache::*;
    match spec {
        crate::project::DependencySpec::Git { .. } => Some(KIND_GIT),
        crate::project::DependencySpec::Semver { .. } if name.starts_with("@std/") => {
            Some(KIND_STD)
        }
        crate::project::DependencySpec::Semver { .. } => Some(KIND_SEMVER),
        _ => None,
    }
}

fn dep_restore_global(
    entry_root: &Path,
    entry_cfg: &ProjectConfig,
    entry_raw: &[u8],
    scope_raw: &[u8],
    lock_raw: &[u8],
    toolchain: &str,
    build_gen: u64,
    restored: &mut BTreeSet<(String, String)>,
) {
    use crate::depcache::*;
    let mut candidates: Vec<(String, &str)> = Vec::new();
    for (pkg, spec) in &entry_cfg.dependencies {
        match spec {
            crate::project::DependencySpec::Alias { .. } => {
                let scope_root = dep_scope_root(entry_root);
                if let Ok((real, resolved)) =
                    resolve_alias_spec(&scope_root, entry_cfg, pkg, &mut Vec::new())
                    && let Some(kind) = dep_kind_for_spec(&real, &resolved)
                {
                    candidates.push((real, kind));
                }
            }
            _ => {
                if let Some(kind) = dep_kind_for_spec(pkg, spec) {
                    candidates.push((pkg.clone(), kind));
                }
            }
        }
    }
    candidates.sort();
    candidates.dedup();
    if !candidates.iter().any(|(pkg, _)| pkg == "@std/prelude") {
        candidates.push(("@std/prelude".to_string(), KIND_STD));
    }
    for (pkg, kind) in candidates {
        if restored.contains(&(pkg.clone(), kind.to_string())) {
            continue;
        }
        let Some(version_key) = dep_version_key(kind, &pkg, entry_root, entry_cfg, None) else {
            continue;
        };
        if !crate::products::exact_pin(kind, &version_key) {
            continue;
        }
        let base = dep_expected_base(kind, &pkg, entry_root, entry_cfg);
        let Some(dir) = crate::products::product_dir(kind, &base, &pkg, &version_key, toolchain)
        else {
            continue;
        };
        for path in crate::products::scan_product_files(&dir) {
            let Some(product) = crate::products::read_product_file(&path) else {
                continue;
            };
            if validate_dep_product(
                &product,
                entry_root,
                entry_cfg,
                entry_raw,
                scope_raw,
                lock_raw,
                toolchain,
                build_gen,
            ) {
                restored.insert((product.pkg.clone(), product.kind.clone()));
                break;
            }
        }
    }
}

pub fn product_statuses(entry_root: &Path) -> Vec<crate::products::ProductStatus> {
    let mut out = Vec::new();
    let entry_cfg = match ProjectConfig::load_from_dir(entry_root) {
        Ok(Some(cfg)) => cfg,
        _ => return out,
    };
    let toolchain = crate::depcache::dep_toolchain_hash(None);
    let mut pkgs: Vec<(String, &str)> = Vec::new();
    for (pkg, spec) in &entry_cfg.dependencies {
        match spec {
            crate::project::DependencySpec::Alias { .. } => {
                let scope_root = dep_scope_root(entry_root);
                if let Ok((real, resolved)) =
                    resolve_alias_spec(&scope_root, &entry_cfg, pkg, &mut Vec::new())
                    && let Some(kind) = dep_kind_for_spec(&real, &resolved)
                {
                    pkgs.push((real, kind));
                }
            }
            _ => {
                if let Some(kind) = dep_kind_for_spec(pkg, spec) {
                    pkgs.push((pkg.clone(), kind));
                }
            }
        }
    }
    pkgs.sort();
    pkgs.dedup();
    for (pkg, kind) in pkgs {
        let version = dep_version_key(kind, &pkg, entry_root, &entry_cfg, None);
        let present = match &version {
            Some(version_key) if crate::products::exact_pin(kind, version_key) => {
                let base = dep_expected_base(kind, &pkg, entry_root, &entry_cfg);
                crate::products::product_dir(kind, &base, &pkg, version_key, &toolchain)
                    .is_some_and(|dir| !crate::products::scan_product_files(&dir).is_empty())
            }
            _ => false,
        };
        out.push(crate::products::ProductStatus {
            pkg,
            kind: kind.to_string(),
            version,
            present,
        });
    }
    out
}

fn read_product_current(
    files: &[crate::depcache::DepFile],
) -> Option<(String, BTreeMap<String, Vec<u8>>)> {
    let mut order: Vec<&crate::depcache::DepFile> = files.iter().collect();
    order.sort_by(|a, b| a.path.cmp(&b.path));
    let mut hasher = Sha256::new();
    hasher.update(&(order.len() as u64).to_le_bytes());
    let mut out: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for f in order {
        let path = PathBuf::from(&f.path);
        let bytes = if is_virtual(&path) {
            // Bypass the resolve overlay: restore runs before any resolve
            // in this build, so the overlay can only hold another build's
            // stale mapping. The pinned cache is the validation source.
            let rest = std_submodule(&path);
            crate::stdvfs::std_source_result(&rest).ok().flatten()?.into_bytes()
        } else {
            std::fs::read(&path).ok()?
        };
        let nb = f.path.as_bytes();
        hasher.update(&(nb.len() as u64).to_le_bytes());
        hasher.update(nb);
        hasher.update(&(bytes.len() as u64).to_le_bytes());
        hasher.update(&bytes);
        if out.insert(f.path.clone(), bytes).is_some() {
            return None;
        }
    }
    Some((crate::depcache::hex_bytes(&hasher.finalize()), out))
}

fn dep_current_root(
    product: &crate::depcache::DepProduct,
    entry_root: &Path,
    entry_cfg: &ProjectConfig,
) -> Option<PathBuf> {
    use crate::depcache::*;
    if product.kind == KIND_STD {
        let anchor = crate::fetch::cache_anchor(entry_root);
        let dir = crate::fetch::local_override_dir(&product.pkg, &anchor)
            .or_else(|| crate::stdvfs::seeded_std_package_dir(&product.pkg))?;
        return std::fs::canonicalize(&dir).ok().or(Some(dir));
    }
    if product.kind == KIND_PATH || product.kind == KIND_WORKSPACE {
        return dep_expected_root(&product.kind, &product.pkg, entry_root, entry_cfg, "");
    }
    let version_key = dep_version_key(&product.kind, &product.pkg, entry_root, entry_cfg, None)?;
    dep_expected_root(&product.kind, &product.pkg, entry_root, entry_cfg, &version_key)
}

fn validate_dep_product(
    product: &crate::depcache::DepProduct,
    entry_root: &Path,
    entry_cfg: &ProjectConfig,
    entry_raw: &[u8],
    scope_raw: &[u8],
    lock_raw: &[u8],
    toolchain: &str,
    build_gen: u64,
) -> bool {
    use crate::depcache::*;
    if product.toolchain != toolchain {
        return false;
    }
    let Some(expected_spec) = dep_expected_spec(&product.kind, &product.pkg, entry_cfg) else {
        return false;
    };
    if product.spec != expected_spec {
        return false;
    }
    let stored_product = product;
    let stored_root = PathBuf::from(&product.root);
    let Some(current_root) = dep_current_root(product, entry_root, entry_cfg) else {
        return false;
    };
    let stored_canon =
        std::fs::canonicalize(&stored_root).unwrap_or_else(|_| stored_root.clone());
    let mut rebased_owned: Option<crate::depcache::DepProduct> = None;
    let product: &crate::depcache::DepProduct = if current_root != stored_canon {
        let mut p = product.clone();
        p.rebase_onto(&current_root);
        rebased_owned = Some(p);
        rebased_owned.as_ref().expect("just set")
    } else {
        product
    };
    let root_path = current_root;
    let dep_cfg_raw = match std::fs::read(root_path.join(crate::project::MANIFEST_FILE)) {
        Ok(b) => b,
        Err(_) => return false,
    };
    let dep_cfg = match ProjectConfig::load_from_dir(&root_path) {
        Ok(Some(c)) => c,
        _ => return false,
    };
    // A cached std product carries raw source, so it must not restore into a
    // target that cannot provide the package's declared capabilities. Without
    // this check a UEFI build's product serves a later host build and the
    // import gate never runs.
    if ensure_target_capabilities(&dep_cfg.name, &dep_cfg).is_err() {
        return false;
    }
    let Some(version_key) =
        dep_version_key(&product.kind, &product.pkg, entry_root, entry_cfg, Some(&dep_cfg))
    else {
        return false;
    };
    if product.version_key != version_key {
        return false;
    }
    if product.kind == KIND_STD {
        if dep_cfg.name != product.pkg || dep_cfg.version != version_key {
            return false;
        }
    } else {
        let Some(expected) =
            dep_expected_root(&product.kind, &product.pkg, entry_root, entry_cfg, &version_key)
        else {
            return false;
        };
        if expected != root_path {
            return false;
        }
    }
    if product.kind == KIND_SEMVER || product.kind == KIND_STD {
        if dep_expected_base(&product.kind, &product.pkg, entry_root, entry_cfg) != product.base {
            return false;
        }
    }
    if product.kind == KIND_GIT {
        if product.commit.is_empty() {
            let anchor = crate::fetch::cache_anchor(entry_root);
            let vendor = anchor.join(crate::fetch::VENDOR_DIR).join(&product.pkg);
            if !vendor.join(crate::project::MANIFEST_FILE).is_file() {
                return false;
            }
        } else if dep_git_commit(&root_path).as_deref() != Some(product.commit.as_str()) {
            return false;
        }
    }
    // KIND_STD uses a project-independent dep set: std resolution inputs
    // are fully covered by version_key, base, and the content digest, so
    // entry/scope/lock bytes are pinned empty. Entry-manifest edits
    // elsewhere then keep hitting, while dep-manifest edits still
    // invalidate. This lets install/download-time std products restore
    // into any project on the same pin instead of sharding per entry.
    let expected_dep_set = if product.kind == KIND_STD {
        dep_set_hex(b"", b"", b"", &dep_cfg_raw, &dep_sub_specs(&dep_cfg))
    } else {
        dep_set_hex(entry_raw, scope_raw, lock_raw, &dep_cfg_raw, &dep_sub_specs(&dep_cfg))
    };
    if expected_dep_set != product.dep_set {
        return false;
    }
    let (digest, mut current) = if rebased_owned.is_some() {
        let mut entries: Vec<(String, Vec<u8>)> =
            Vec::with_capacity(stored_product.files.len());
        for f in &stored_product.files {
            let disk = crate::depcache::rebase_path_under(
                Path::new(&f.path),
                &stored_root,
                &root_path,
            );
            let bytes = if is_virtual(&disk) {
                let rest = std_submodule(&disk);
                match crate::stdvfs::std_source_result(&rest) {
                    Ok(Some(src)) => src.into_bytes(),
                    _ => return false,
                }
            } else {
                match std::fs::read(&disk) {
                    Ok(b) => b,
                    Err(_) => return false,
                }
            };
            entries.push((f.path.clone(), bytes));
        }
        let Some((_, current)) = read_product_current(&product.files) else {
            return false;
        };
        (crate::depcache::content_digest_hex(&entries), current)
    } else {
        let Some(pair) = read_product_current(&product.files) else {
            return false;
        };
        pair
    };
    if digest != product.content {
        return false;
    }
    let mut edges = Vec::with_capacity(product.edges.len());
    for e in &product.edges {
        edges.push((
            PathBuf::from(&e.from),
            e.source.clone(),
            PathBuf::from(&e.target),
            e.dep_root.as_ref().map(PathBuf::from),
            e.meta.clone(),
        ));
    }
    let mut blobs = Vec::with_capacity(product.files.len());
    for f in &product.files {
        let Some(bytes) = current.remove(&f.path) else {
            continue;
        };
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        blobs.push((PathBuf::from(&f.path), text));
    }
    crate::depcache::memo_install(build_gen, &edges);
    crate::depcache::bytes_install(build_gen, &blobs);
    crate::depcache::note_hit();
    true
}

fn dep_populate_for_entry(entry_root: Option<&PathBuf>, log: &[LoggedEdge]) {
    let Some(entry_root) = entry_root else { return };
    let Some((entry_cfg, entry_raw, scope_raw, lock_raw)) = dep_entry_snapshot(entry_root) else {
        return;
    };
    let toolchain = crate::depcache::dep_toolchain_hash(None);
    let mut groups: BTreeMap<(String, String), Vec<&LoggedEdge>> = BTreeMap::new();
    for e in log {
        let Some((pkg, kind)) = e.meta.clone() else {
            continue;
        };
        groups.entry((pkg, kind)).or_default().push(e);
    }
    for ((pkg, kind), edges) in &groups {
        build_dep_product(
            entry_root,
            &entry_cfg,
            &entry_raw,
            &scope_raw,
            &lock_raw,
            &toolchain,
            pkg,
            kind,
            edges,
            log,
        );
    }
}

fn build_dep_product(
    entry_root: &Path,
    entry_cfg: &ProjectConfig,
    entry_raw: &[u8],
    scope_raw: &[u8],
    lock_raw: &[u8],
    toolchain: &str,
    pkg: &str,
    kind: &str,
    edges: &[&LoggedEdge],
    log: &[LoggedEdge],
) {
    use crate::depcache::*;
    let mut dep_root: Option<PathBuf> = None;
    for e in edges {
        match (&dep_root, &e.dep_root) {
            (None, r) => dep_root = r.clone(),
            (Some(a), Some(b)) if a == b => {}
            _ => return,
        }
    }
    if kind != KIND_STD && dep_root.is_none() {
        return;
    }
    let mut files: BTreeSet<PathBuf> = BTreeSet::new();
    for e in edges {
        files.insert(e.target.clone());
    }
    loop {
        let mut grown = false;
        for e in log {
            if e.meta.is_some() {
                continue;
            }
            if files.contains(&e.from) && files.insert(e.target.clone()) {
                grown = true;
            }
        }
        if !grown {
            break;
        }
    }
    let mut real_paths: BTreeMap<PathBuf, PathBuf> = BTreeMap::new();
    for target in &files {
        if is_virtual(target) {
            let Some(real) = std_overlay_lookup(target).or_else(|| virtual_source_path(target))
            else {
                return;
            };
            real_paths.insert(target.clone(), real);
        }
    }
    let package_root = match dep_root.clone() {
        Some(r) => r,
        None => {
            let Some(first_virtual) = files.iter().find(|p| is_virtual(p)) else {
                return;
            };
            let first_real = &real_paths[first_virtual];
            let Some(root) = find_manifest_root(first_real) else {
                return;
            };
            for target in &files {
                if is_virtual(target) && !real_paths[target].starts_with(&root) {
                    return;
                }
            }
            root
        }
    };
    if kind != KIND_STD && package_root == *entry_root {
        return;
    }
    let mut blobs: Vec<(String, Vec<u8>)> = Vec::with_capacity(files.len());
    for target in &files {
        let disk = real_paths.get(target).unwrap_or(target);
        let bytes = match std::fs::read(disk) {
            Ok(b) => b,
            Err(_) => return,
        };
        if std::str::from_utf8(&bytes).is_err() {
            return;
        }
        blobs.push((target.to_string_lossy().replace('\\', "/"), bytes));
    }
    let dep_cfg_raw = match std::fs::read(package_root.join(crate::project::MANIFEST_FILE)) {
        Ok(b) => b,
        Err(_) => return,
    };
    let dep_cfg = match ProjectConfig::load_from_dir(&package_root) {
        Ok(Some(c)) => c,
        _ => return,
    };
    let Some(version_key) = dep_version_key(kind, pkg, entry_root, entry_cfg, Some(&dep_cfg))
    else {
        return;
    };
    let Some(spec) = dep_expected_spec(kind, pkg, entry_cfg) else {
        return;
    };
    let base = dep_expected_base(kind, pkg, entry_root, entry_cfg);
    let commit = if kind == KIND_GIT {
        let anchor = crate::fetch::cache_anchor(entry_root);
        let vendor = anchor.join(crate::fetch::VENDOR_DIR).join(pkg);
        if vendor.join(crate::project::MANIFEST_FILE).is_file() {
            String::new()
        } else {
            match dep_git_commit(&package_root) {
                Some(c) => c,
                None => return,
            }
        }
    } else {
        String::new()
    };
    let mut stored_edges: BTreeSet<(String, String, String, Option<String>)> = BTreeSet::new();
    for e in edges {
        stored_edges.insert((
            e.from.to_string_lossy().replace('\\', "/"),
            e.source.clone(),
            e.target.to_string_lossy().replace('\\', "/"),
            e.dep_root.as_ref().map(|p| p.to_string_lossy().replace('\\', "/")),
        ));
    }
    for e in log {
        if e.meta.is_some() {
            continue;
        }
        if files.contains(&e.from) {
            stored_edges.insert((
                e.from.to_string_lossy().replace('\\', "/"),
                e.source.clone(),
                e.target.to_string_lossy().replace('\\', "/"),
                e.dep_root.as_ref().map(|p| p.to_string_lossy().replace('\\', "/")),
            ));
        }
    }
    let dep_set = if kind == KIND_STD {
        dep_set_hex(b"", b"", b"", &dep_cfg_raw, &dep_sub_specs(&dep_cfg))
    } else {
        dep_set_hex(entry_raw, scope_raw, lock_raw, &dep_cfg_raw, &dep_sub_specs(&dep_cfg))
    };
    let product = DepProduct {
        pkg: pkg.to_string(),
        kind: kind.to_string(),
        spec,
        version_key: version_key.clone(),
        toolchain: toolchain.to_string(),
        dep_set,
        content: content_digest_hex(&blobs),
        root: package_root.to_string_lossy().replace('\\', "/"),
        base,
        commit,
        files: blobs
            .iter()
            .map(|(p, b)| DepFile { path: p.clone(), bytes: b.clone() })
            .collect(),
        edges: stored_edges
            .iter()
            .map(|(from, source, target, dep_root)| DepEdge {
                from: from.clone(),
                source: source.clone(),
                target: target.clone(),
                dep_root: dep_root.clone(),
                meta: Some((pkg.to_string(), kind.to_string())),
            })
            .collect(),
    };
    let path = product_path(entry_root, pkg, &version_key, toolchain);
    if path.parent().is_some_and(|p| std::fs::create_dir_all(p).is_err()) {
        return;
    }
    let encoded = encode_product(&product);
    if std::fs::read(&path).is_ok_and(|existing| existing == encoded) {
        return;
    }
    if std::fs::write(&path, &encoded).is_ok() {
        note_populated();
        crate::products::mirror_product(&product);
    }
}

fn find_manifest_root(start: &Path) -> Option<PathBuf> {
    let mut dir = start.parent()?.to_path_buf();
    for _ in 0..8 {
        if dir.join(crate::project::MANIFEST_FILE).is_file() {
            return Some(dir);
        }
        if !dir.pop() {
            return None;
        }
    }
    None
}

pub struct LoggedEdge {
    pub from: PathBuf,
    pub source: String,
    pub target: PathBuf,
    pub dep_root: Option<PathBuf>,
    pub meta: Option<(String, String)>,
}

enum LoadResult {
    Ready(Arc<A::Module>),
    ParseErrs(Vec<Diagnostic>),
    Fatal(Diagnostic),
}

trait VisitBackend {
    fn load(&self, path: &Path) -> LoadResult;
    fn resolve(
        &self,
        path: &Path,
        source: &str,
    ) -> Result<(PathBuf, Option<PathBuf>, Option<(String, String)>), Diagnostic>;
}

struct LiveBackend;

impl VisitBackend for LiveBackend {
    fn load(&self, path: &Path) -> LoadResult {
        if !is_virtual(path)
            && !project_has(path)
            && crate::depcache::bytes_get(path).is_none()
            && let Some(module) = parse_cached_stamp(path)
        {
            return LoadResult::Ready(module);
        }
        if is_virtual(path)
            && overlay_value(path).is_none()
            && crate::depcache::bytes_get(path).is_none()
            && let Some(src) = crate::stdvfs::std_source_arc(&std_submodule(path))
        {
            return match parse_cached_at(path, &src) {
                Ok(module) => LoadResult::Ready(module),
                Err(errs) => LoadResult::ParseErrs(tag_file(errs, path)),
            };
        }
        match read_source(path) {
            Err(e) => LoadResult::Fatal(e),
            Ok(src) => match parse_cached_at(path, &src) {
                Ok(module) => LoadResult::Ready(module),
                Err(errs) => LoadResult::ParseErrs(tag_file(errs, path)),
            },
        }
    }

    fn resolve(
        &self,
        path: &Path,
        source: &str,
    ) -> Result<(PathBuf, Option<PathBuf>, Option<(String, String)>), Diagnostic> {
        resolve_import_meta(path, source)
    }
}

struct MemoryBackend {
    provided: BTreeMap<PathBuf, Arc<A::Module>>,
}

impl MemoryBackend {
    fn provided_relative(&self, from: &Path, source: &str) -> Option<PathBuf> {
        let candidates = relative_candidates(from, source);
        for cand in &candidates {
            if self.provided.contains_key(cand) {
                return Some(cand.clone());
            }
        }
        for cand in &candidates {
            if let Some(key) = self
                .provided
                .keys()
                .find(|key| normalize_lexical(key) == *cand)
            {
                return Some(key.clone());
            }
        }
        None
    }
}

impl VisitBackend for MemoryBackend {
    fn load(&self, path: &Path) -> LoadResult {
        if let Some(module) = self.provided.get(path) {
            return LoadResult::Ready(Arc::clone(module));
        }
        LiveBackend.load(path)
    }

    fn resolve(
        &self,
        path: &Path,
        source: &str,
    ) -> Result<(PathBuf, Option<PathBuf>, Option<(String, String)>), Diagnostic> {
        if source.starts_with('.') {
            if let Some(hit) = self.provided_relative(path, source) {
                return Ok((hit, None, None));
            }
        }
        if is_std_spec(source) {
            let virtual_path = PathBuf::from(format!("{}{}", STD_SCOPE, std_rest(source)));
            if self.provided.contains_key(&virtual_path) {
                return Ok((virtual_path, None, None));
            }
        }
        let (target, dep_root, meta) = LiveBackend.resolve(path, source)?;
        if self.provided.contains_key(&target) {
            return Ok((target, dep_root, meta));
        }
        Ok((target, dep_root, meta))
    }
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            std::path::Component::RootDir => out.push(Path::new("/")),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            std::path::Component::Normal(s) => out.push(s),
            std::path::Component::Prefix(p) => out.push(p.as_os_str()),
        }
    }
    out
}

fn relative_candidates(from: &Path, source: &str) -> Vec<PathBuf> {
    let origin = if is_virtual(from) {
        virtual_source_path(from).unwrap_or_else(|| from.to_path_buf())
    } else {
        from.to_path_buf()
    };
    let base = origin.parent().unwrap_or(Path::new(".")).join(source);
    let mut probed: Vec<PathBuf> = Vec::new();
    if base.extension().is_some() {
        probed.push(base.clone());
    } else {
        probed.push(base.with_extension("rnx"));
        probed.push(base.join("mod.rnx"));
        probed.push(base.join("index.rnx"));
    }
    probed.iter().map(|p| normalize_lexical(p)).collect()
}

fn tag_file(errs: Vec<Diagnostic>, path: &Path) -> Vec<Diagnostic> {
    errs.into_iter()
        .map(|e| match e.file {
            Some(_) => e,
            None => e.with_file(path.to_path_buf()),
        })
        .collect()
}

struct CachedFile {
    load: LoadResult,
}

struct ReplayBackend {
    files: std::cell::RefCell<BTreeMap<PathBuf, CachedFile>>,
}

impl VisitBackend for ReplayBackend {
    fn load(&self, path: &Path) -> LoadResult {
        // visit_impl loads each path at most once (state guard), so the
        // cached entry can be moved out instead of cloned.
        match self.files.borrow_mut().remove(path) {
            Some(f) => f.load,
            None => LiveBackend.load(path),
        }
    }

    fn resolve(
        &self,
        path: &Path,
        source: &str,
    ) -> Result<(PathBuf, Option<PathBuf>, Option<(String, String)>), Diagnostic> {
        LiveBackend.resolve(path, source)
    }
}

fn snapshot_overlay() -> BTreeMap<PathBuf, PathBuf> {
    STD_OVERLAY.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn restore_overlay(snap: &BTreeMap<PathBuf, PathBuf>) {
    *STD_OVERLAY.lock().unwrap_or_else(|e| e.into_inner()) = snap.clone();
}

fn overlay_value(path: &Path) -> Option<PathBuf> {
    STD_OVERLAY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(path)
        .cloned()
}

struct Discover<'a> {
    pool: Option<&'a rayon::ThreadPool>,
    dep_gen: Option<u64>,
    files: BTreeMap<PathBuf, CachedFile>,
    visited: BTreeSet<PathBuf>,
    overlay_base: BTreeMap<PathBuf, PathBuf>,
    observed: BTreeMap<PathBuf, (Option<PathBuf>, BTreeSet<Option<PathBuf>>)>,
    clash: bool,
    prune_from: Option<PathBuf>,
    prune_rests: BTreeSet<String>,
}

impl<'a> Discover<'a> {
    fn new(pool: Option<&'a rayon::ThreadPool>, overlay_base: BTreeMap<PathBuf, PathBuf>) -> Self {
        Discover {
            pool,
            dep_gen: crate::depcache::current_build_gen(),
            files: BTreeMap::new(),
            visited: BTreeSet::new(),
            overlay_base,
            observed: BTreeMap::new(),
            clash: false,
            prune_from: None,
            prune_rests: BTreeSet::new(),
        }
    }

    fn observe_std(&mut self, source: &str) {
        let key = PathBuf::from(format!("{}{}", STD_SCOPE, std_rest(source)));
        let current = overlay_value(&key);
        let entry = self
            .observed
            .entry(key.clone())
            .or_insert_with(|| (self.overlay_base.get(&key).cloned(), BTreeSet::new()));
        entry.1.insert(current);
        let (base, seen) = entry;
        if seen.len() > 1
            || (base.is_some()
                && seen.len() == 1
                && seen.iter().next().and_then(|o| o.as_ref()) != base.as_ref())
        {
            self.clash = true;
        }
    }

    fn run(&mut self, seeds: Vec<PathBuf>) {
        let mut frontier = seeds;
        loop {
            if self.clash {
                return;
            }
            frontier.sort();
            frontier.dedup();
            let batch: Vec<PathBuf> = frontier
                .drain(..)
                .filter(|p| !self.visited.contains(p))
                .collect();
            for p in &batch {
                self.visited.insert(p.clone());
            }
            if batch.is_empty() {
                break;
            }
            let dep_gen = self.dep_gen;
            let loaded: Vec<(PathBuf, LoadResult)> = match self.pool {
                Some(pool) => pool.install(|| {
                    use rayon::prelude::*;
                    batch
                        .par_iter()
                        .map(|p| {
                            crate::depcache::install_build_gen(dep_gen);
                            (p.clone(), LiveBackend.load(p))
                        })
                        .collect()
                }),
                None => batch.into_iter().map(|p| (p.clone(), LiveBackend.load(&p))).collect(),
            };
            let mut next: Vec<PathBuf> = Vec::new();
            for (path, load) in loaded {
                if self.clash {
                    return;
                }
                let sources: Vec<String> = match &load {
                    LoadResult::Ready(m) => {
                        module_sources(&m.decls).into_iter().map(|(s, _)| s.to_string()).collect()
                    }
                    _ => Vec::new(),
                };
                let sources: Vec<String> =
                    if self.prune_from.as_ref() == Some(&path) && !self.prune_rests.is_empty() {
                        sources
                            .into_iter()
                            .filter(|s| {
                                !(is_std_spec(s) && self.prune_rests.contains(std_rest(s)))
                            })
                            .collect()
                    } else {
                        sources
                    };
                for source in &sources {
                    let target = match resolve_import_meta(&path, source) {
                        Ok((target, _, _)) => Some(target),
                        Err(_) => None,
                    };
                    if is_std_spec(source) {
                        self.observe_std(source);
                        if self.clash {
                            return;
                        }
                    }
                    if let Some(target) = target {
                        next.push(target);
                    }
                }
                self.files.insert(path, CachedFile { load });
            }
            frontier = next;
        }
    }
}

fn assemble_graph<B: VisitBackend>(
    root: &Path,
    base: &Path,
    entry_root: Option<PathBuf>,
    extra_canon: &[(PathBuf, Result<PathBuf, Diagnostic>)],
    want_prelude: bool,
    backend: &B,
    dep_gen: Option<u64>,
    prelude_prune: Option<&(PathBuf, BTreeSet<String>)>,
) -> Result<ModuleGraph, Vec<Diagnostic>> {
    let mut order: Vec<ModuleFile> = Vec::new();
    let mut state: BTreeMap<PathBuf, u8> = BTreeMap::new();
    let mut stack: Vec<PathBuf> = Vec::new();
    if let Some(r) = entry_root.clone() {
        stack.push(r);
    }
    let mut parse_errors: Vec<Diagnostic> = Vec::new();
    let mut edge_log: Vec<LoggedEdge> = Vec::new();
    visit_impl(
        root,
        base,
        root,
        entry_root.as_ref(),
        &mut state,
        &mut order,
        &mut stack,
        &mut parse_errors,
        &mut edge_log,
        backend,
        None,
    )
    .map_err(|e| vec![e])?;
    let mut extras: Vec<PathBuf> = Vec::new();
    for (orig, result) in extra_canon {
        match result {
            Ok(c) => extras.push(c.clone()),
            Err(_) => {
                parse_errors.push(Diagnostic::new(
                    Code::E108,
                    format!("cannot read `{}`", orig.display()),
                ));
            }
        }
    }
    extras.sort();
    extras.dedup();
    for e in extras {
        visit_impl(
            &e,
            base,
            root,
            entry_root.as_ref(),
            &mut state,
            &mut order,
            &mut stack,
            &mut parse_errors,
            &mut edge_log,
            backend,
            None,
        )
        .map_err(|e| vec![e])?;
    }
    if want_prelude {
        let prelude = selected_prelude()
            .map(|(spec, _)| prelude_virtual_path(&spec))
            .unwrap_or_else(|| PathBuf::from(PRELUDE_SPEC));
        let prune_arg: PreludePrune<'_> =
            prelude_prune.map(|(p, s)| (p.as_path(), s));
        visit_impl(
            &prelude,
            base,
            root,
            entry_root.as_ref(),
            &mut state,
            &mut order,
            &mut stack,
            &mut parse_errors,
            &mut edge_log,
            backend,
            prune_arg,
        )
        .map_err(|e| vec![e])?;
    }
    if parse_errors.is_empty() {
        if dep_gen.is_some() {
            dep_populate_for_entry(entry_root.as_ref(), &edge_log);
        }
        Ok(ModuleGraph { root: root.to_path_buf(), files: order })
    } else {
        Err(parse_errors)
    }
}

type PreludePrune<'a> = Option<(&'a Path, &'a BTreeSet<String>)>;

fn visit(
    path: &Path,
    base: &Path,
    root: &Path,
    entry_root: Option<&PathBuf>,
    state: &mut BTreeMap<PathBuf, u8>,
    order: &mut Vec<ModuleFile>,
    stack: &mut Vec<PathBuf>,
    parse_errors: &mut Vec<Diagnostic>,
    edge_log: &mut Vec<LoggedEdge>,
    prelude_prune: PreludePrune<'_>,
) -> Result<(), Diagnostic> {
    visit_impl(
        path,
        base,
        root,
        entry_root,
        state,
        order,
        stack,
        parse_errors,
        edge_log,
        &LiveBackend,
        prelude_prune,
    )
}

fn visit_impl<B: VisitBackend>(
    path: &Path,
    base: &Path,
    root: &Path,
    entry_root: Option<&PathBuf>,
    state: &mut BTreeMap<PathBuf, u8>,
    order: &mut Vec<ModuleFile>,
    stack: &mut Vec<PathBuf>,
    parse_errors: &mut Vec<Diagnostic>,
    edge_log: &mut Vec<LoggedEdge>,
    backend: &B,
    prelude_prune: PreludePrune<'_>,
) -> Result<(), Diagnostic> {
    match state.get(path) {
        Some(_) => return Ok(()),
        None => {}
    }
    state.insert(path.to_path_buf(), 1);
    let mut module = match backend.load(path) {
        LoadResult::Ready(module) => module,
        LoadResult::ParseErrs(errs) => {
            parse_errors.extend(errs);
            return Ok(());
        }
        LoadResult::Fatal(e) => return Err(e),
    };
    if let Some((prelude_path, pruned)) = prelude_prune
        && path == prelude_path
        && !pruned.is_empty()
    {
        strip_pruned_prelude_decls(Arc::make_mut(&mut module), pruned);
    }
    if crate::data_import::has_data_imports(&module) {
        let confinement = package_ctx_of(path)
            .ok()
            .flatten()
            .map(|(root, _)| root)
            .or_else(|| entry_root.cloned());
        match crate::data_import::synthesize_data_imports(Arc::make_mut(&mut module), path, confinement.as_deref()) {
            Ok(data_files) => {
                for (target, source) in data_files {
                    edge_log.push(LoggedEdge {
                        from: path.to_path_buf(),
                        source,
                        target,
                        dep_root: None,
                        meta: None,
                    });
                }
            }
            Err(errs) => {
                parse_errors.extend(tag_file(errs, path));
                return Ok(());
            }
        }
    }
    let mut deps: Vec<(PathBuf, Option<PathBuf>)> = Vec::new();
    for (source, source_span) in module_sources(&module.decls) {
        {
            let (target, dep_root, meta) = backend.resolve(path, source)
                .map_err(|mut e: Diagnostic| {
                    e.span = Some(source_span);
                    if e.file.is_none() {
                        e.file = Some(path.to_path_buf());
                    }
                    e
                })?;
            let child = (target, dep_root);
            edge_log.push(LoggedEdge {
                from: path.to_path_buf(),
                source: source.to_string(),
                target: child.0.clone(),
                dep_root: child.1.clone(),
                meta: meta.clone(),
            });
            if let Some(dep_root) = &child.1
                && stack.contains(dep_root)
            {
                let mut e = Diagnostic::new(
                    Code::E107,
                    format!("circular package dependency on `{source}`"),
                );
                e.span = Some(source_span);
                e.file = Some(path.to_path_buf());
                return Err(e);
            }
            deps.push(child);
        }
    }
    deps.sort();
    deps.dedup();
    for (child, dep_root) in deps {
        if let Some(dep) = dep_root {
            stack.push(dep);
            let r = visit_impl(
                &child, base, root, entry_root, state, order, stack, parse_errors, edge_log,
                backend, prelude_prune,
            );
            stack.pop();
            r?;
        } else {
            visit_impl(
                &child, base, root, entry_root, state, order, stack, parse_errors, edge_log,
                backend, prelude_prune,
            )?;
        }
    }
    state.insert(path.to_path_buf(), 2);
    let key = if path == root {
        String::new()
    } else if is_virtual(path) {
        std_key(path)
    } else {
        package_key(path, base, entry_root)?
    };
    order.push(ModuleFile {
        path: path.to_path_buf(),
        key,
        kind: if path == root { ModuleKind::Entry } else { ModuleKind::Imported },
        module,
    });
    Ok(())
}

fn package_key(path: &Path, base: &Path, entry_root: Option<&PathBuf>) -> Result<String, Diagnostic> {
    // @std/* packages load through both real vendor paths and virtual
    // "@std/<pkg>/<subpath>" specs (subpath is relative to src/). Both
    // routes must mint the same key so a type has one mangled identity.
    if let Some((pkg_root, cfg)) = package_ctx_of(path)?
        && let Some(short) = cfg.name.strip_prefix("@std/")
    {
        let rel = path.strip_prefix(&pkg_root).unwrap_or(path);
        let mut parts: Vec<String> = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        if parts.first().is_some_and(|first| first == "src") {
            parts.remove(0);
        }
        if let Some(last) = parts.last_mut() {
            *last = last.strip_suffix(".rnx").unwrap_or(last).to_string();
        }
        if parts == ["lib"] {
            return Ok(format!("std.{short}"));
        }
        return Ok(format!("std.{}.{}", short, parts.join(".")));
    }
    let out = match package_ctx_of(path)? {
        Some((pkg_root, cfg)) if Some(&pkg_root) != entry_root => {
            let rel = path.strip_prefix(&pkg_root).unwrap_or(path);
            let mut parts: Vec<String> = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect();
            if let Some(last) = parts.last_mut() {
                *last = last.strip_suffix(".rnx").unwrap_or(last).to_string();
            }
            Ok(format!("{}.{}", cfg.name, parts.join(".")))
        }
        _ => {
            if path.strip_prefix(base).is_err()
                && let Some(root) = entry_root
                && let Ok(rel) = path.strip_prefix(root)
            {
                let mut parts: Vec<String> = rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect();
                if let Some(last) = parts.last_mut() {
                    *last = last.strip_suffix(".rnx").unwrap_or(last).to_string();
                }
                return Ok(parts.join("."));
            }
            Ok(module_key(base, path))
        }
    };
    out
}

fn rename_decl(decl: &mut A::Decl, own: &BTreeMap<Arc<str>, String>) {
    let slot = match decl {
        A::Decl::Fn(d) => Some(&mut d.name),
        A::Decl::Class { name, .. }
        | A::Decl::Struct { name, .. }
        | A::Decl::Enum { name, .. }
        | A::Decl::Interface { name, .. }
        | A::Decl::Record { name, .. } => Some(name),
        A::Decl::Const { name, .. } => Some(name),
        _ => None,
    };
    if let Some(name) = slot {
        if let Some(mangled) = own.get(&**name) {
            *name = mangled.as_str().into();
        }
    }
}

struct Rewriter<'a> {
    own: &'a BTreeMap<Arc<str>, String>,
    aliases: &'a BTreeMap<Arc<str>, String>,
    namespaces: &'a BTreeMap<Arc<str>, String>,
    macros: &'a BTreeMap<Arc<str>, String>,
    data: &'a BTreeMap<Arc<str>, String>,
    locals: Vec<BTreeSet<Arc<str>>>,
}

impl Rewriter<'_> {
    fn mapped(&self, name: &str) -> Option<String> {
        if self.locals.iter().any(|s| s.contains(name)) {
            return None;
        }
        if let Some(m) = self.own.get(name) {
            return Some(m.clone());
        }
        self.aliases.get(name).cloned()
    }

    fn ident(&self, name: &mut std::sync::Arc<str>) {
        if let Some(m) = self.mapped(name) {
            *name = m.into();
        }
    }

    // `print(...)` keeps resolving to the deprecated builtin even though a
    // call macro of the same name exists; other macro names are qualified
    // here so the checker can report a normal call to a macro function.
    fn macro_call_name(&self, callee: &mut A::Spanned<A::Expr>) {
        let A::Expr::Ident(name) = &callee.node else {
            return;
        };
        if self.locals.iter().any(|s| s.contains(&**name))
            || self.own.contains_key(&**name)
            || self.aliases.contains_key(&**name)
            || crate::semantic::scope_builtin(name)
        {
            return;
        }
        if let Some(m) = self.macros.get(&**name) {
            callee.node = A::Expr::Ident(m.as_str().into());
        }
    }

    fn ty(&self, t: &mut A::Type) {
        if let Some(first) = t.path.first() {
            if !is_foundation_type_name(first) && self.locals.iter().all(|s| !s.contains(&**first)) {
                if let Some(m) = self.own.get(&**first).or_else(|| self.aliases.get(&**first)) {
                    t.path[0] = m.as_str().into();
                } else if let Some(nskey) = self.namespaces.get(&**first) {
                    if t.path.len() > 1 {
                        t.path[0] = format!("{}.{}", nskey, t.path[1]).into();
                        t.path.remove(1);
                    }
                }
            }
        }
        for a in &mut t.args {
            self.ty(a);
        }
        for x in &mut t.tuple {
            self.ty(x);
        }
        for x in &mut t.union {
            self.ty(x);
        }
        if let Some(sig) = t.fn_sig.as_mut() {
            for p in &mut sig.params {
                self.ty(p);
            }
            if let Some(r) = sig.ret.as_mut() {
                self.ty(r);
            }
        }
    }

    fn scope<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        self.locals.push(BTreeSet::new());
        let out = f(self);
        self.locals.pop();
        out
    }

    fn decl(&mut self, decl: &mut A::Decl) {
        match decl {
            A::Decl::Fn(d) => self.func(d),
            A::Decl::Class { extends, with, members, .. } => {
                if let Some(t) = extends {
                    self.ty(t);
                }
                for t in with.iter_mut() {
                    self.ty(t);
                }
                for m in members.iter_mut() {
                    self.member(&mut m.node);
                }
            }
            A::Decl::Struct { members, .. } => {
                for m in members.iter_mut() {
                    self.member(&mut m.node);
                }
            }
            A::Decl::Interface { members, .. } => {
                for m in members.iter_mut() {
                    self.member(&mut m.node);
                }
            }
            A::Decl::Extension { target, members, .. } => {
                self.ty(target);
                for m in members.iter_mut() {
                    self.member(&mut m.node);
                }
            }
            A::Decl::Record { fields, .. } => {
                for f in fields.iter_mut() {
                    self.ty(&mut f.ty);
                }
            }
            A::Decl::Enum { members, .. } => {
                for m in members.iter_mut() {
                    for p in m.payload.iter_mut() {
                        self.ty(p);
                    }
                }
            }
            A::Decl::Const { ty, value, .. } => {
                if let Some(t) = ty {
                    self.ty(t);
                }
                self.expr(&mut value.node);
            }
            A::Decl::Stmt(s) => {
                self.scope(|rw| rw.stmt(&mut s.node));
            }
            _ => {}
        }
    }

    fn member(&mut self, m: &mut A::ClassMember) {
        match m {
            A::ClassMember::Field(f) => {
                if let Some(t) = f.ty.as_mut() {
                    self.ty(t);
                }
                if let Some(v) = f.value.as_mut() {
                    self.expr(&mut v.node);
                }
            }
            A::ClassMember::Method(d) => self.func(d),
            A::ClassMember::Init { params, body } => {
                self.scope(|rw| {
                    for p in params.iter_mut() {
                        rw.param(p);
                    }
                    rw.block(body);
                });
            }
            A::ClassMember::Deinit(b) => self.scope(|rw| rw.block(b)),
            A::ClassMember::OnReload { params, body } => {
                self.scope(|rw| {
                    for p in params.iter_mut() {
                        rw.param(p);
                    }
                    rw.block(body);
                });
            }
        }
    }

    fn func(&mut self, d: &mut A::FnDecl) {
        for p in d.params.iter_mut() {
            if let Some(t) = p.ty.as_mut() {
                self.ty(t);
            }
        }
        if let Some(t) = d.ret.as_mut() {
            self.ty(t);
        }
        self.scope(|rw| {
            for p in d.params.iter() {
                rw.declare(&p.name);
            }
            for p in d.params.iter_mut() {
                if let Some(v) = p.default.as_mut() {
                    rw.expr(&mut v.node);
                }
            }
            match &mut d.body {
                A::FnBody::Block(b) => rw.block(b),
                A::FnBody::Expr(e) => rw.expr(&mut e.node),
            }
        });
    }

    fn param(&mut self, p: &mut A::Param) {
        if let Some(t) = p.ty.as_mut() {
            self.ty(t);
        }
        if let Some(v) = p.default.as_mut() {
            self.expr(&mut v.node);
        }
        self.declare(&p.name);
    }

    fn declare(&mut self, name: &Arc<str>) {
        if let Some(top) = self.locals.last_mut() {
            top.insert(name.clone());
        }
    }

    fn block(&mut self, b: &mut A::Block) {
        self.scope(|rw| {
            for s in b.stmts.iter_mut() {
                rw.stmt(&mut s.node);
            }
        });
    }

    fn stmt(&mut self, s: &mut A::Stmt) {
        match s {
            A::Stmt::Var { ty, value, name, .. } => {
                if let Some(t) = ty {
                    self.ty(t);
                }
                self.expr(&mut value.node);
                self.declare(name);
            }
            A::Stmt::DestructureTuple { names, ty, value } => {
                if let Some(t) = ty {
                    self.ty(t);
                }
                self.expr(&mut value.node);
                for n in names {
                    self.declare(n);
                }
            }
            A::Stmt::DestructureRecord { fields, rest, value } => {
                self.expr(&mut value.node);
                for (_, local) in fields {
                    self.declare(local);
                }
                if let Some(r) = rest {
                    self.declare(r);
                }
            }
            A::Stmt::DestructureArray { names, rest, value } => {
                self.expr(&mut value.node);
                for n in names.iter().chain(rest.iter()) {
                    self.declare(n);
                }
            }
            A::Stmt::Assign { target, value, .. } => {
                self.expr(&mut target.node);
                self.expr(&mut value.node);
            }
            A::Stmt::Expr(e) => self.expr(&mut e.node),
            A::Stmt::If { cond, then, otherwise } => {
                match cond {
                    A::IfCond::Expr(e) => self.expr(&mut e.node),
                    A::IfCond::Let { name, value } => {
                        self.expr(&mut value.node);
                        self.declare(name);
                    }
                }
                self.block(then);
                if let Some(e) = otherwise {
                    match e {
                        A::Else::Block(b) => self.block(b),
                        A::Else::If(s) => self.stmt(&mut s.node),
                    }
                }
            }
            A::Stmt::For { binding, iter, body } => {
                self.expr(&mut iter.node);
                let names = match binding {
                    A::ForBinding::One(n) => vec![n.clone()],
                    A::ForBinding::Many(ns) => ns.clone(),
                };
                self.scope(|rw| {
                    for n in &names {
                        rw.declare(n);
                    }
                    rw.block(body);
                });
            }
            A::Stmt::While { cond, body } => {
                self.expr(&mut cond.node);
                self.block(body);
            }
            A::Stmt::DoWhile { body, cond } => {
                self.block(body);
                self.expr(&mut cond.node);
            }
            A::Stmt::Switch { scrutinee, cases, default } => {
                self.expr(&mut scrutinee.node);
                for c in cases.iter_mut() {
                    self.pattern(&mut c.pattern);
                    if let Some(g) = c.guard.as_mut() {
                        self.expr(&mut g.node);
                    }
                    self.scope(|rw| {
                        for s in c.body.iter_mut() {
                            rw.stmt(&mut s.node);
                        }
                    });
                }
                if let Some(stmts) = default {
                    self.scope(|rw| {
                        for s in stmts.iter_mut() {
                            rw.stmt(&mut s.node);
                        }
                    });
                }
            }
            A::Stmt::Return(e) => {
                if let Some(e) = e {
                    self.expr(&mut e.node);
                }
            }
            A::Stmt::Assert(e) => self.expr(&mut e.node),
            A::Stmt::Defer(b) => self.block(b),
            A::Stmt::Guard { name, value, otherwise } => {
                self.expr(&mut value.node);
                self.declare(name);
                self.block(otherwise);
            }
            A::Stmt::Try { body, catch, finally } => {
                self.block(body);
                if let Some((name, block)) = catch {
                    self.scope(|rw| {
                        rw.declare(name);
                        rw.block(block);
                    });
                }
                if let Some(b) = finally {
                    self.block(b);
                }
            }
            A::Stmt::Throw(e) => {
                if let Some(e) = e {
                    self.expr(&mut e.node);
                }
            }
            A::Stmt::UnsafeBlock(b) => self.block(b),
            A::Stmt::ArenaBlock { arena, body } => {
                self.expr(&mut arena.node);
                self.block(body);
            }
            A::Stmt::Slot { body, .. } => self.block(body),
            A::Stmt::Spread { value, .. } => self.expr(&mut value.node),
            A::Stmt::Break | A::Stmt::Continue | A::Stmt::Fallthrough | A::Stmt::Pass | A::Stmt::Empty => {}
        }
    }

    fn pattern(&mut self, p: &mut A::Pattern) {
        match p {
            A::Pattern::Literal(e) => self.expr(&mut e.node),
            A::Pattern::Range { lo, hi, .. } => {
                self.expr(&mut lo.node);
                self.expr(&mut hi.node);
            }
            A::Pattern::Is(t) => self.ty(t),
            A::Pattern::Enum { path, args } => {
                if path.len() > 1 {
                    if let Some(first) = path.first() {
                        if let Some(m) = self.own.get(&**first).or_else(|| self.aliases.get(&**first)) {
                            path[0] = m.as_str().into();
                        }
                    }
                }
                for a in args.iter_mut() {
                    self.pattern(a);
                }
            }
            A::Pattern::Wildcard => {}
        }
    }

    fn expr(&mut self, e: &mut A::Expr) {
        match e {
            A::Expr::Ident(n) => {
                if !self.locals.iter().any(|s| s.contains(&**n))
                    && let Some(target) = self.data.get(&**n).cloned()
                {
                    *e = A::Expr::Call {
                        callee: Box::new(A::sp(A::Expr::Ident(target.into()), Span { start: 0, end: 0 })),
                        type_args: Vec::new(),
                        args: Vec::new(),
                        trailing: None,
                    };
                    return;
                }
                if &**n == "rnx"
                    && !self.locals.iter().any(|s| s.contains(&**n))
                    && !self.own.contains_key(&**n)
                    && !self.aliases.contains_key(&**n)
                    && !self.namespaces.contains_key(&**n)
                {
                    if let Some(target) = crate::prelude::canonical_path("RnxHost") {
                        *e = A::Expr::New {
                            target: target.into(),
                            type_args: Vec::new(),
                            args: Vec::new(),
                        };
                        return;
                    }
                }
                if !self.locals.iter().any(|s| s.contains(&**n))
                    && !self.own.contains_key(&**n)
                    && !self.aliases.contains_key(&**n)
                {
                    if let Some(nskey) = self.namespaces.get(&**n).cloned() {
                        if !nskey.is_empty() {
                            *e = A::Expr::New {
                                target: ns_class_name(n, &nskey).into(),
                                type_args: Vec::new(),
                                args: Vec::new(),
                            };
                            return;
                        }
                    }
                }
                self.ident(n)
            }
            A::Expr::Bytes(_) => {}
            A::Expr::Array(items) => {
                for i in items.iter_mut() {
                    self.expr(&mut i.expr.node);
                }
            }
            A::Expr::Record(fields) => {
                for e in fields.iter_mut() {
                    self.expr(&mut e.value_mut().node);
                }
            }
            A::Expr::MapLiteral(entries) => {
                for e in entries.iter_mut() {
                    self.expr(&mut e.value_mut().node);
                }
            }
            A::Expr::Binary { lhs, rhs, .. } => {
                self.expr(&mut lhs.node);
                self.expr(&mut rhs.node);
            }
            A::Expr::Is { base, target } => {
                self.expr(&mut base.node);
                self.ty(target);
            }
            A::Expr::Unary { rhs, .. } => self.expr(&mut rhs.node),
            A::Expr::Postfix { expr, .. } => self.expr(&mut expr.node),
            A::Expr::Await(e) => self.expr(&mut e.node),
            A::Expr::Tuple(items) => {
                for i in items.iter_mut() {
                    self.expr(&mut i.node);
                }
            }
            A::Expr::TupleGet { base, .. } => self.expr(&mut base.node),
            A::Expr::Ternary { cond, then, otherwise } => {
                self.expr(&mut cond.node);
                self.expr(&mut then.node);
                self.expr(&mut otherwise.node);
            }
            A::Expr::Coalesce { lhs, rhs } => {
                self.expr(&mut lhs.node);
                self.expr(&mut rhs.node);
            }
            A::Expr::OptChain { base, .. } => self.expr(&mut base.node),
            A::Expr::OptCall { base, args, .. } => {
                self.expr(&mut base.node);
                for a in args.iter_mut() {
                    self.expr(&mut a.value.node);
                }
            }
            A::Expr::Range { lo, hi, .. } => {
                self.expr(&mut lo.node);
                self.expr(&mut hi.node);
            }
            A::Expr::Call { callee, type_args, args, trailing } => {
                self.macro_call_name(callee);
                self.expr(&mut callee.node);
                for t in type_args.iter_mut() {
                    self.ty(t);
                }
                for a in args.iter_mut() {
                    self.expr(&mut a.value.node);
                }
                if let Some(b) = trailing {
                    self.block(b);
                }
            }
            A::Expr::New { target, type_args, args } => {
                self.ident(target);
                for t in type_args.iter_mut() {
                    self.ty(t);
                }
                for a in args.iter_mut() {
                    self.expr(&mut a.value.node);
                }
            }
            A::Expr::Index { base, index } => {
                self.expr(&mut base.node);
                self.expr(&mut index.node);
            }
            A::Expr::Member { base, field } => {
                if let A::Expr::Ident(ns) = &base.node {
                    if !self.locals.iter().any(|s| s.contains(&**ns))
                        && !self.own.contains_key(&**ns)
                        && !self.aliases.contains_key(&**ns)
                    {
                        if let Some(nskey) = self.namespaces.get(&**ns).cloned() {
                            *e = A::Expr::Ident(format!("{nskey}.{field}").into());
                            return;
                        }
                    }
                }
                self.expr(&mut base.node)
            }
            A::Expr::Macro { name, args, .. } => {
                if let Some(m) = self.macros.get(&**name) {
                    *name = m.as_str().into();
                } else {
                    self.ident(name);
                }
                for a in args.iter_mut() {
                    self.expr(&mut a.node);
                }
            }
            A::Expr::Closure { params, ret, body, .. } => {
                for p in params.iter_mut() {
                    if let Some(t) = p.ty.as_mut() {
                        self.ty(t);
                    }
                }
                if let Some(t) = ret {
                    self.ty(t);
                }
                self.scope(|rw| {
                    for p in params.iter() {
                        rw.declare(&p.name);
                    }
                    match body {
                        A::FnBody::Block(b) => rw.block(b),
                        A::FnBody::Expr(x) => rw.expr(&mut x.node),
                    }
                });
            }
            A::Expr::UnsafeBlock(b) => self.block(b),
            A::Expr::Cast { expr, ty } => {
                self.expr(&mut expr.node);
                self.ty(ty);
            }
            A::Expr::Propagate(inner) => self.expr(&mut inner.node),
            A::Expr::Switch { scrutinee, cases, default } => {
                self.expr(&mut scrutinee.node);
                for c in cases.iter_mut() {
                    self.pattern(&mut c.pattern);
                    if let Some(g) = c.guard.as_mut() {
                        self.expr(&mut g.node);
                    }
                    self.scope(|rw| match &mut c.body {
                        A::SwitchExprBody::Expr(x) => rw.expr(&mut x.node),
                        A::SwitchExprBody::Block(b) => rw.block(b),
                    });
                }
                if let Some(d) = default {
                    self.scope(|rw| match d {
                        A::SwitchExprBody::Expr(x) => rw.expr(&mut x.node),
                        A::SwitchExprBody::Block(b) => rw.block(b),
                    });
                }
            }
            A::Expr::Interp(parts) => {
                for part in parts.iter_mut() {
                    if let A::InterpPart::Expr(x) = part {
                        self.expr(&mut x.node);
                    }
                }
            }
            A::Expr::Markup(m) => {
                if let Some(callee) = &mut m.callee {
                    self.expr(&mut callee.node);
                }
                for t in m.type_args.iter_mut() {
                    self.ty(t);
                }
                for attr in m.attrs.iter_mut() {
                    if let Some(v) = &mut attr.value {
                        self.expr(&mut v.node);
                    }
                }
                for child in m.children.iter_mut() {
                    match child {
                        A::MarkupChild::Expr(x) | A::MarkupChild::Element(x) => {
                            self.expr(&mut x.node)
                        }
                        A::MarkupChild::Text { .. } => {}
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fetch::testkit;

    fn graph_file(path: &str, key: &str, src: &str) -> ModuleFile {
        ModuleFile {
            path: PathBuf::from(path),
            key: key.to_string(),
            kind: ModuleKind::Imported,
            module: Arc::new(crate::parser::Parser::parse_module(src).unwrap()),
        }
    }

    #[test]
    fn parse_cache_hit_returns_same_arc() {
        let dir = crate::scratch::dir("parse-cache-arc");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("probe.rnx");
        let src = "fn parse_cache_arc_probe(): Int { return 1; }\n";
        std::fs::write(&path, src).unwrap();
        let a = parse_cached_at(&path, src).unwrap();
        let b = parse_cached_at(&path, src).unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        std::fs::write(&path, src).unwrap();
        let c = parse_cached_at(&path, src).unwrap();
        assert!(Arc::ptr_eq(&a, &c));
    }

    #[test]
    fn line_col_at_matches_scan_on_every_offset() {
        fn scan(src: &str, offset: u32) -> (u32, u32) {
            let off = (offset as usize).min(src.len());
            let head = &src[..off];
            let line = head.bytes().filter(|&b| b == b'\n').count() as u32 + 1;
            let col = off as u32 - head.rfind('\n').map(|i| i as u32 + 1).unwrap_or(0) + 1;
            (line, col)
        }
        for src in ["", "a", "ab\ncd\n", "\n\nx\n", "no newline at end\nlast", "a\n\n"] {
            let starts = line_starts(src);
            for off in 0..=(src.len() as u32 + 2) {
                assert_eq!(line_col_at(&starts, src.len(), off), scan(src, off), "src={src:?} off={off}");
            }
        }
    }

    #[test]
    fn live_backend_stamp_hits_unchanged_file_and_reparses_changed_file() {
        fn load(path: &Path) -> Arc<A::Module> {
            match LiveBackend.load(path) {
                LoadResult::Ready(module) => module,
                _ => panic!("expected a ready module for {}", path.display()),
            }
        }
        let dir = crate::scratch::dir("live-backend-stamp");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("stamp_probe.rnx");
        std::fs::write(&path, "fn stamp_probe_one(): Int { return 1; }\n").unwrap();
        let first = load(&path);
        let second = load(&path);
        assert!(Arc::ptr_eq(&first, &second), "unchanged file must hit the parse cache");
        std::fs::write(&path, "fn stamp_probe_two_longer(): Int { return 2; }\n").unwrap();
        let third = load(&path);
        assert!(!Arc::ptr_eq(&first, &third), "changed file must not reuse the stale module");
        let names: Vec<&str> = third
            .decls
            .iter()
            .filter_map(|d| match &d.node {
                A::Decl::Fn(f) => Some(&*f.name),
                _ => None,
            })
            .collect();
        assert_eq!(names, ["stamp_probe_two_longer"]);
    }

    #[test]
    fn parse_digest_memo_skips_rehash_for_unchanged_stamp() {
        let dir = crate::scratch::dir("parse-digest-memo");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("digest_probe.rnx");
        let src = "fn parse_digest_memo_probe(): Int { return 2; }\n";
        let stamp = (
            src.len() as u64,
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000),
        );
        let (d1, hit1) = parse_digest_for(&path, Some(stamp), src);
        assert!(!hit1);
        let other = "fn parse_digest_memo_probe(): Int { return 3; }\n";
        assert_eq!(other.len(), src.len());
        let (d2, hit2) = parse_digest_for(&path, Some(stamp), other);
        assert!(hit2);
        assert_eq!(d1, d2);
        let bumped = (stamp.0, stamp.1 + std::time::Duration::from_secs(5));
        let (d3, hit3) = parse_digest_for(&path, Some(bumped), src);
        assert!(!hit3);
        assert_eq!(d1, d3);
    }

    #[test]
    fn implicit_variant_patterns_ignore_import_aliases() {
        let own = BTreeMap::new();
        let aliases: BTreeMap<Arc<str>, String> = BTreeMap::from([
            ("Date".into(), "std.time.Date".to_string()),
            ("AriaCurrent".into(), "AccesskitAriaCurrent".to_string()),
        ]);
        let namespaces = BTreeMap::new();
        let macros = BTreeMap::new();
        let data = BTreeMap::new();
        let mut rw = Rewriter {
            own: &own,
            aliases: &aliases,
            namespaces: &namespaces,
            macros: &macros,
            data: &data,
            locals: Vec::new(),
        };
        let mut implicit = A::Pattern::Enum {
            path: vec!["Date".into()],
            args: Vec::new(),
        };
        rw.pattern(&mut implicit);
        let A::Pattern::Enum { path, .. } = implicit else { panic!("enum pattern expected") };
        assert_eq!(path, vec!["Date".into()]);

        let mut qualified = A::Pattern::Enum {
            path: vec!["AriaCurrent".into(), "Date".into()],
            args: Vec::new(),
        };
        rw.pattern(&mut qualified);
        let A::Pattern::Enum { path, .. } = qualified else { panic!("enum pattern expected") };
        assert_eq!(path, vec!["AccesskitAriaCurrent".into(), "Date".into()]);
    }

    #[test]
    fn std_package_real_and_virtual_routes_share_one_key() {
        let root = crate::scratch::dir("pkg-key-std");
        std::fs::create_dir_all(root.join("src/host")).unwrap();
        std::fs::write(
            root.join("Project.config"),
            "export default {\n    project: { name: \"@std/app\", version: \"0.4.0\" },\n    entries: { main: \"lib.rnx\" },\n}\n",
        )
        .unwrap();
        std::fs::write(root.join("src/host/a11y.rnx"), "pub class A11yNode {}\n").unwrap();
        std::fs::write(root.join("lib.rnx"), "pub fn main(): Int { return 0 }\n").unwrap();
        let base = root.parent().unwrap().to_path_buf();
        let entry_root = root.parent().unwrap().join("consumer");
        let real = package_key(&root.join("src/host/a11y.rnx"), &base, Some(&entry_root)).unwrap();
        let virtual_key = std_key(Path::new("@std/app/host/a11y"));
        assert_eq!(real, virtual_key);
        assert_eq!(real, "std.app.host.a11y");
        let real_lib = package_key(&root.join("lib.rnx"), &base, Some(&entry_root)).unwrap();
        assert_eq!(real_lib, std_key(Path::new("@std/app")));
        assert_eq!(real_lib, "std.app");
    }

    #[test]
    fn same_file_via_two_routes_emits_declarations_once() {
        let src = "pub class A11yNode {\n    let id: Int\n    init(id: Int) { this.id = id }\n}\n";
        let graph = ModuleGraph {
            root: PathBuf::from("main.rnx"),
            files: vec![
                graph_file("main.rnx", "", "pub fn main(): Int { return 0 }\n"),
                graph_file("/vendor/app/src/host/a11y.rnx", "std.app.host.a11y", src),
                graph_file("@std/app/host/a11y", "std.app.host.a11y", src),
                graph_file("@std/time/host/a11y", "std.time.host.a11y", src),
            ],
        };
        let merged = graph.resolve().unwrap();
        let classes: Vec<&str> = merged
            .decls
            .iter()
            .filter_map(|decl| match &decl.node {
                A::Decl::Class { name, .. } => Some(&**name),
                _ => None,
            })
            .collect();
        assert_eq!(
            classes.iter().filter(|name| **name == "std.app.host.a11y.A11yNode").count(),
            1,
            "{classes:?}"
        );
        assert_eq!(
            classes.iter().filter(|name| **name == "std.time.host.a11y.A11yNode").count(),
            1,
            "{classes:?}"
        );
    }

    #[test]
    fn in_memory_graph_resolves_relative_imports_without_files() {
        let base = crate::scratch::dir("inmem-graph");
        std::fs::create_dir_all(&base).unwrap();
        let entry = base.join("main.rnx");
        let helper = base.join("helper.rnx");
        assert!(!entry.exists() && !helper.exists());
        let graph = ModuleGraph::from_sources_graph(
            &base,
            &entry,
            vec![
                (
                    entry.clone(),
                    "import { answer } from \"./helper\";\nfn Main(): Int { return answer(); }\n"
                        .to_string(),
                ),
                (
                    helper.clone(),
                    "pub fn answer(): Int { return 42; }\n".to_string(),
                ),
            ],
        )
        .unwrap();
        assert!(graph.files.iter().any(|f| f.path == entry));
        assert!(graph.files.iter().any(|f| f.path == helper));
        let merged = graph.resolve().unwrap();
        let names: Vec<&str> = merged
            .decls
            .iter()
            .filter_map(|decl| match &decl.node {
                A::Decl::Fn(f) => Some(&*f.name),
                _ => None,
            })
            .collect();
        assert!(names.iter().any(|n| n.ends_with("answer")), "{names:?}");
        assert!(names.iter().any(|n| n.ends_with("Main")), "{names:?}");
        assert!(!entry.exists() && !helper.exists());
        drop(base);
    }

    #[test]
    fn prelude_graph_rejects_a_package_that_imports_the_prelude() {
        let graph = ModuleGraph {
            root: PathBuf::from("main.rnx"),
            files: vec![
                graph_file(
                    "@std/prelude",
                    "std.prelude",
                    "export { Marker } from \"@std/io\";\n",
                ),
                graph_file(
                    "@std/io",
                    "std.io",
                    "import { Marker } from \"@std/prelude\";\nexport fn Marker() {}\n",
                ),
            ],
        };
        let err = graph.check_prelude_graph(Path::new(".")).unwrap_err();
        assert_eq!(err.code, Code::E108);
        assert!(
            err.message.contains("@std/prelude -> @std/io -> @std/prelude"),
            "{}",
            err.message
        );
    }

    fn registry_app(tag: &str, registry_url: &str) -> crate::scratch::Scratch {
        let root = crate::scratch::dir(&format!("modreg-{tag}"));
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("Project.config"),
            format!(
                "export default {{\n    project: {{\n        name: \"app\",\n        version: \"0.1.0\"\n    }},\n    dependencies: {{\n        \"@acme/widget\": {{ version: \"^1.0.0\" }}\n    }},\n    registry: {{ url: \"{registry_url}\" }}\n}}\n"
            ),
        )
        .unwrap();
        std::fs::write(
            root.join("src").join("main.rnx"),
            "import { hello } from \"@acme/widget\";\nfn Main(): Int { return hello(); }\n",
        )
        .unwrap();
        root
    }

    fn prelude_config(deps: &str) -> ProjectConfig {
        let text = format!(
            "export default {{\n    project: {{ name: \"app\", version: \"0.1.0\" }},\n    dependencies: {{ {deps} }}\n}}\n"
        );
        crate::project::parse_manifest_for_publish(&text)
            .expect("manifest parses")
            .0
            .expect("project table")
    }

    #[test]
    fn prelude_spec_precedence_is_project_then_target_then_stock() {
        let host = sysroot::target::Target::host().unwrap();
        let root = PathBuf::from(".");
        assert_eq!(
            prelude_spec_with_target(&root, None, &host),
            "@std/prelude"
        );

        let mut target = host.clone();
        target.prelude = "@uefi/prelude".to_string();
        assert_eq!(
            prelude_spec_with_target(&root, None, &target),
            "@uefi/prelude"
        );

        let cfg = prelude_config(
            "\"@std/prelude\": { alias: \"@local/prelude\" }, \"@local/prelude\": { path: \"deps/prelude\" }",
        );
        assert_eq!(
            prelude_spec_with_target(&root, Some(&cfg), &target),
            "@local/prelude"
        );
    }

    #[test]
    fn prelude_spec_follows_an_alias_chain() {
        let cfg = prelude_config(
            "\"@std/prelude\": { alias: \"@local/mid\" }, \"@local/mid\": { alias: \"@local/prelude\" }, \"@local/prelude\": { path: \"deps/prelude\" }",
        );
        let host = sysroot::target::Target::host().unwrap();
        assert_eq!(
            prelude_spec_with_target(&PathBuf::from("."), Some(&cfg), &host),
            "@local/prelude"
        );
    }

    fn start_widget_server() -> testkit::MockRegistry {
        let (manifest, pairs, digest, _, _) = testkit::fixture_tree("@acme/widget", "1.2.0");
        let node = testkit::node_json("@acme/widget", "1.2.0", &digest, false);
        testkit::MockRegistry::start(testkit::MockConfig {
            version_spec: 0,
            capabilities: vec!["tombstones"],
            resolve_status: 200,
            resolve_body: testkit::resolve_json_static(&[node]),
            manifest_status: 200,
            fallback_tarball: Vec::new(),
            manifest_error: String::new(),
            manifest_override: Some(manifest),
            chunk_override: Some(pairs),
        })
    }

    #[test]
    fn semver_import_resolves_through_registry() {
        let (_guard, _cache) = testkit::isolate_cache("modreg");
        let server = start_widget_server();
        plant_prelude_cache(&server.base);
        let root = registry_app("live", &server.base);
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let lock = crate::deplock::ProjectDepLock::resolve(&root, &cfg).unwrap();
        lock.write(&root).unwrap();
        let entry = root.join("src").join("main.rnx");
        let graph = ModuleGraph::build(&entry).unwrap();
        assert!(graph.files.iter().any(|f| f.path.ends_with("src/main.rnx")));
        let merged = graph.resolve().unwrap();
        assert!(!merged.decls.is_empty());
        let bodies = server.resolve_bodies();
        assert!(!bodies.is_empty());
        assert_eq!(testkit::requirement(&bodies[0], "@acme/widget"), "^1.0.0");
        drop(root);
    }

    #[test]
    fn floating_range_without_lock_fails_naming_rnx_lock() {
        let (_guard, _cache) = testkit::isolate_cache("modfloat");
        let dead = "http://127.0.0.1:9";
        plant_prelude_cache(dead);
        let root = registry_app("float", dead);
        let entry = root.join("src").join("main.rnx");
        let err = match ModuleGraph::build(&entry) {
            Ok(_) => panic!("a floating range without a lock must fail"),
            Err(e) => e,
        };
        assert_eq!(err.code, Code::E115);
        assert!(err.message.contains("@acme/widget"), "{}", err.message);
        assert!(err.message.contains("^1.0.0"), "{}", err.message);
        assert!(err.message.contains("rnx lock"), "{}", err.message);
        assert!(
            err.hint.as_deref().unwrap_or_default().contains("rnx lock"),
            "{err:?}"
        );
        drop(root);
    }

    #[test]
    fn locked_registry_version_pins_the_request() {
        let (_guard, _cache) = testkit::isolate_cache("modpin");
        let server = start_widget_server();
        plant_prelude_cache(&server.base);
        let root = registry_app("pinned", &server.base);
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let mut lock = crate::deplock::ProjectDepLock::resolve(&root, &cfg).unwrap();
        lock.write(&root).unwrap();
        let entry = root.join("src").join("main.rnx");
        let graph = ModuleGraph::build(&entry).unwrap();
        assert!(!graph.resolve().unwrap().decls.is_empty());
        let bodies = server.resolve_bodies();
        assert_eq!(bodies.len(), 1);
        assert_eq!(testkit::requirement(&bodies[0], "@acme/widget"), "^1.0.0");
        drop(root);
    }

    fn std_overrides(url: &str) -> BTreeMap<String, crate::project::RegistryConfig> {
        let mut m = BTreeMap::new();
        m.insert("@std".to_string(), testkit::registry_cfg(url));
        m
    }

    fn dead_overrides() -> BTreeMap<String, crate::project::RegistryConfig> {
        std_overrides("http://127.0.0.1:1")
    }

    fn start_std_server() -> testkit::MockRegistry {
        let pin = env!("CARGO_PKG_VERSION");
        let (manifest, pairs, digest, _, _) = testkit::fixture_tree("@std/fs", pin);
        let node = testkit::node_json("@std/fs", pin, &digest, false);
        testkit::MockRegistry::start(testkit::MockConfig {
            version_spec: 0,
            capabilities: vec!["tombstones"],
            resolve_status: 200,
            resolve_body: testkit::resolve_json_static(&[node]),
            manifest_status: 200,
            fallback_tarball: Vec::new(),
            manifest_error: String::new(),
            manifest_override: Some(manifest),
            chunk_override: Some(pairs),
        })
    }

    // A registry path that resolves to nothing. No directory is created, so
    // there is nothing to clean up.
    fn dead_from() -> PathBuf {
        std::env::temp_dir().join(format!("rnx-nostd-{}-missing", std::process::id()))
    }

    fn plant_prelude_cache(_base: &str) {
        let pin = env!("CARGO_PKG_VERSION");
        testkit::plant_store_package(
            "@std/prelude",
            pin,
            &"ef".repeat(32),
            "",
            testkit::minimal_prelude_source(),
        );
    }

    #[test]
    fn std_resolves_through_registry_under_the_hood() {
        let (_guard, _cache) = testkit::isolate_cache("stdreg");
        let server = start_std_server();
        let (target, dep, _) = resolve_std_with_registries(
            &dead_from(),
            "@std/fs",
            "fs",
            None,
            &std_overrides(&server.base),
        )
        .unwrap();
        assert_eq!(target, PathBuf::from("@std/fs"));
        assert!(dep.is_none());
        let overlaid = std_overlay_get(&PathBuf::from("@std/fs")).unwrap();
        assert!(overlaid.ends_with("src/main.rnx"));
        let bodies = server.resolve_bodies();
        assert!(!bodies.is_empty());
        assert_eq!(
            testkit::requirement(bodies.last().unwrap(), "@std/fs"),
            env!("CARGO_PKG_VERSION")
        );
    }

    #[test]
    fn std_cache_hit_needs_no_network() {
        let (_guard, _cache) = testkit::isolate_cache("stdcache");
        let server = start_std_server();
        let first = resolve_std_with_registries(
            &dead_from(),
            "@std/fs",
            "fs",
            None,
            &std_overrides(&server.base),
        )
        .unwrap();
        let served = server.requests().len();
        assert!(served > 0);
        let second = resolve_std_with_registries(
            &dead_from(),
            "@std/fs",
            "fs",
            None,
            &std_overrides(&server.base),
        )
        .unwrap();
        assert_eq!(first, second);
        assert_eq!(server.requests().len(), served);
    }

    #[test]
    fn std_missing_cache_fails_loudly_offline() {
        let (_guard, _cache) = testkit::isolate_cache("stdfb");
        let err = resolve_std_with_registries(&dead_from(), "@std/fs", "fs", None, &dead_overrides())
            .unwrap_err();
        assert_eq!(err.code, Code::E113);
        assert!(err.message.contains("127.0.0.1:1"), "{}", err.message);
        assert!(
            err.hint.as_deref().unwrap_or_default().contains("rnx download"),
            "{:?}",
            err.hint
        );
        assert_eq!(std_overlay_get(&PathBuf::from("@std/fs")), None);
    }

    #[test]
    fn std_unknown_module_errors() {
        let (_guard, _cache) = testkit::isolate_cache("stdbad");
        let err =
            resolve_std_with_registries(&dead_from(), "@std/nope", "nope", None, &dead_overrides())
                .unwrap_err();
        assert!(err.message.contains("unknown standard library module"));
        assert_eq!(std_overlay_get(&PathBuf::from("@std/nope")), None);
    }

    fn project_shell(tag: &str) -> (crate::scratch::Scratch, PathBuf) {
        let root = crate::scratch::dir(&format!("modshell-{tag}"));
        std::fs::write(
            root.join("Project.config"),
            "export default {\n    project: {\n        name: \"probe\",\n        version: \"0.1.0\"\n    }\n}\n",
        )
        .unwrap();
        let from = root.join("src").join("main.rnx");
        std::fs::create_dir_all(from.parent().unwrap()).unwrap();
        std::fs::write(&from, "fn Main(): Int { return 1; }\n").unwrap();
        (root, from)
    }

    fn write_std_vendor(root: &std::path::Path, top: &str, version: &str, main: &str) -> PathBuf {
        let dir = root.join(crate::fetch::VENDOR_DIR).join(format!("@std/{top}"));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join(crate::project::MANIFEST_FILE),
            format!(
                "export default {{\n    project: {{\n        name: \"@std/{top}\",\n        version: \"{version}\"\n    }},\n    entries: {{\n        main: \"src/main.rnx\"\n    }}\n}}\n"
            ),
        )
        .unwrap();
        std::fs::write(dir.join("src").join("main.rnx"), main).unwrap();
        dir
    }

    #[test]
    fn std_vendor_override_resolves_offline() {
        let (_guard, _cache) = testkit::isolate_cache("stdvendor");
        let (root, from) = project_shell("stdvendor");
        let cli = env!("CARGO_PKG_VERSION");
        let vendor = write_std_vendor(root.path(), "time", cli, "vendored time\n");
        let (target, dep, meta) =
            resolve_std_with_registries(&from, "@std/time", "time", None, &dead_overrides())
                .expect("vendored stdlib must resolve with no network");
        assert_eq!(target, PathBuf::from("@std/time"));
        assert!(dep.is_none());
        assert_eq!(meta.map(|(_, kind)| kind), Some(crate::depcache::KIND_STD.to_string()));
        let real = std_overlay_get(&PathBuf::from("@std/time"))
            .expect("std overlay must point at the vendored file");
        assert_eq!(real, std::fs::canonicalize(vendor.join("src").join("main.rnx")).unwrap());
        let served = read_source(&PathBuf::from("@std/time")).unwrap();
        assert_eq!(served, "vendored time\n");
        assert!(crate::fetch::local_override_used("@std/time"));
        drop(root);
    }

    #[test]
    fn std_vendor_version_mismatch_fails_closed() {
        let (_guard, _cache) = testkit::isolate_cache("stdvendermismatch");
        let (root, from) = project_shell("stdvendermismatch");
        write_std_vendor(root.path(), "time", "9.9.9", "future\n");
        let err =
            resolve_std_with_registries(&from, "@std/time", "time", None, &dead_overrides())
                .unwrap_err();
        assert_eq!(err.code, Code::E113);
        assert!(err.message.contains("9.9.9"), "{}", err.message);
        assert_eq!(std_overlay_get(&PathBuf::from("@std/time")), None);
        drop(root);
    }

    #[test]
    fn semver_vendor_override_beats_registry_cache() {
        let (_guard, _cache) = testkit::isolate_cache("modvendor");
        let server = start_widget_server();
        plant_prelude_cache(&server.base);
        let root = registry_app("vendorlive", &server.base);
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let lock = crate::deplock::ProjectDepLock::resolve(&root, &cfg).unwrap();
        lock.write(&root).unwrap();
        let entry = root.join("src").join("main.rnx");
        let graph = ModuleGraph::build(&entry).unwrap();
        assert!(graph.files.iter().any(|f| f.path.ends_with("src/main.rnx")));
        let served = server.requests().len();
        assert!(served > 0);
        let vendor = root.join(crate::fetch::VENDOR_DIR).join("@acme/widget");
        std::fs::create_dir_all(vendor.join("src")).unwrap();
        std::fs::write(
            vendor.join(crate::project::MANIFEST_FILE),
            "export default {\n    project: {\n        name: \"@acme/widget\",\n        version: \"1.2.0\"\n    },\n    entries: {\n        main: \"src/main.rnx\"\n    }\n}\n",
        )
        .unwrap();
        std::fs::write(
            vendor.join("src").join("main.rnx"),
            "export fn hello(): Int { return 2; }\n",
        )
        .unwrap();
        let (target, dep_root, _) = resolve_package(&entry, "@acme/widget").unwrap();
        assert_eq!(dep_root.unwrap(), std::fs::canonicalize(&vendor).unwrap());
        assert_eq!(target, std::fs::canonicalize(vendor.join("src").join("main.rnx")).unwrap());
        assert!(crate::fetch::local_override_used("@acme/widget"));
        assert_eq!(server.requests().len(), served);
        drop(root);
    }

    #[test]
    fn std_overlay_serves_registry_bytes() {
        let (_guard, _cache) = testkit::isolate_cache("stdread");
        let server = start_std_server();
        resolve_std_with_registries(
            &dead_from(),
            "@std/fs",
            "fs",
            None,
            &std_overrides(&server.base),
        )
        .unwrap();
        let src = read_source(&PathBuf::from("@std/fs")).unwrap();
        assert!(src.contains("export fn hello"));
    }

    #[test]
    fn from_source_offline_no_cache_fails_loudly() {
        let (_guard, _cache) = testkit::isolate_cache("srcfb");
        let err = ModuleGraph::from_source("fn Main(): Int { return 1; }\n").unwrap_err();
        assert_eq!(err.code, Code::E113);
        assert!(err.message.contains("registry"), "{}", err.message);
        assert!(
            err.hint.as_deref().unwrap_or_default().contains("rnx download"),
            "{:?}",
            err.hint
        );
    }

    static DEP_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct EnvUnsetOnDrop;
    impl EnvUnsetOnDrop {
        fn set(key: &str, val: &str) -> Self {
            unsafe {
                std::env::set_var(key, val);
            }
            EnvUnsetOnDrop
        }
    }
    impl Drop for EnvUnsetOnDrop {
        fn drop(&mut self) {
            unsafe {
                std::env::remove_var("RNX_DEP_CACHE");
            }
        }
    }

    fn depcache_fixture(tag: &str, dep_version: &str) -> (crate::scratch::Scratch, PathBuf, PathBuf, PathBuf) {
        let base = crate::scratch::dir(&format!("depcache-{tag}"));
        let app = base.join("app");
        let dep = base.join("libs").join("utils");
        std::fs::create_dir_all(app.join("src")).unwrap();
        std::fs::create_dir_all(dep.join("src")).unwrap();
        std::fs::write(
            dep.join("Project.config"),
            format!(
                "export default {{\n    project: {{\n        name: \"utils\",\n        version: \"{dep_version}\"\n    }}\n}}\n"
            ),
        )
        .unwrap();
        std::fs::write(
            dep.join("src").join("main.rnx"),
            "import { bonus } from \"./extra\";\nexport fn helper(): Int { return bonus(); }\n",
        )
        .unwrap();
        std::fs::write(
            dep.join("src").join("extra.rnx"),
            "export fn bonus(): Int { return 1; }\n",
        )
        .unwrap();
        std::fs::write(
            app.join("Project.config"),
            "export default {\n    project: {\n        name: \"app\",\n        version: \"0.1.0\"\n    },\n    dependencies: {\n        \"utils\": \"../libs/utils\"\n    }\n}\n",
        )
        .unwrap();
        std::fs::write(
            app.join("src").join("main.rnx"),
            "import { helper } from \"utils\";\nfn Main(): Int { return helper(); }\n",
        )
        .unwrap();
        (base, app.join("src").join("main.rnx"), app, dep)
    }

    fn plant_default_prelude() {
        plant_prelude_cache(&crate::fetch::expand_registry_base(""));
    }

    fn merged_debug(entry: &Path) -> String {
        let graph = ModuleGraph::build(entry).unwrap();
        format!("{:?}", graph.resolve().unwrap())
    }

    fn dep_product_file(app: &Path, version: &str) -> PathBuf {
        crate::depcache::product_path(
            app,
            "utils",
            version,
            &crate::depcache::dep_toolchain_hash(None),
        )
    }

    #[test]
    fn depcache_second_build_hits_with_identical_merge() {
        let _serial = DEP_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (_guard, _cache) = testkit::isolate_cache("dephit");
        crate::depcache::reset_stats();
        plant_default_prelude();
        let (_g, entry, app, _dep) = depcache_fixture("hit", "1.0.0");
        let first = merged_debug(&entry);
        assert!(first.contains("Int(1)"), "{first}");
        let (_, _, populated) = crate::depcache::stats();
        assert!(populated > 0, "miss path must populate the dep product");
        assert!(dep_product_file(&app, "1.0.0").is_file());
        let (_, memo_before, _) = crate::depcache::stats();
        let (hits_before, _, _) = crate::depcache::stats();
        let second = merged_debug(&entry);
        assert_eq!(first, second);
        let (hits_after, memo_after, _) = crate::depcache::stats();
        assert!(hits_after > hits_before, "second build must restore a dep product");
        assert!(memo_after > memo_before, "second build must skip resolution via memo");
        let _no_cache = EnvUnsetOnDrop::set("RNX_DEP_CACHE", "0");
        let third = merged_debug(&entry);
        drop(_no_cache);
        assert_eq!(first, third);
        let _ = std::fs::remove_dir_all(app.parent().unwrap());
    }

    #[test]
    fn depcache_dep_edit_invalidates() {
        let _serial = DEP_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (_guard, _cache) = testkit::isolate_cache("depedit");
        crate::depcache::reset_stats();
        plant_default_prelude();
        let (_g, entry, app, dep) = depcache_fixture("edit", "1.0.0");
        let first = merged_debug(&entry);
        assert!(first.contains("Int(1)"), "{first}");
        assert_eq!(merged_debug(&entry), first);
        std::fs::write(dep.join("src").join("extra.rnx"), "export fn bonus(): Int { return 2; }\n")
            .unwrap();
        let (hits_before, _, _) = crate::depcache::stats();
        let third = merged_debug(&entry);
        assert!(third.contains("Int(2)"), "{third}");
        assert_ne!(first, third);
        let (hits_after, _, _) = crate::depcache::stats();
        assert_eq!(hits_before, hits_after, "edited dep must miss the cache");
        let fourth = merged_debug(&entry);
        assert_eq!(third, fourth);
        let (hits_final, _, _) = crate::depcache::stats();
        assert!(hits_final > hits_after, "repopulation must hit again");
        let _ = std::fs::remove_dir_all(app.parent().unwrap());
    }

    #[test]
    fn depcache_version_bump_and_toolchain_change_invalidate() {
        let _serial = DEP_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (_guard, _cache) = testkit::isolate_cache("depver");
        crate::depcache::reset_stats();
        plant_default_prelude();
        let (_g, entry, app, dep) = depcache_fixture("ver", "1.0.0");
        let first = merged_debug(&entry);
        assert!(dep_product_file(&app, "1.0.0").is_file());
        let prof = crate::depcache::DepProfile {
            release: true,
            opt_level: 2,
            target: None,
            host: "x86_64-unknown-linux-gnu".to_string(),
            debug: false,
            runtime_hash: "rt".to_string(),
            llvm_version: "llvm23".to_string(),
        };
        let other_toolchain = crate::depcache::dep_toolchain_hash(Some(&prof));
        assert_ne!(other_toolchain, crate::depcache::dep_toolchain_hash(None));
        let other_path =
            crate::depcache::product_path(&app, "utils", "1.0.0", &other_toolchain);
        assert_ne!(other_path, dep_product_file(&app, "1.0.0"));
        std::fs::write(
            dep.join("Project.config"),
            "export default {\n    project: {\n        name: \"utils\",\n        version: \"2.0.0\"\n    }\n}\n",
        )
        .unwrap();
        let (hits_before, _, _) = crate::depcache::stats();
        let second = merged_debug(&entry);
        assert_eq!(first, second, "version bump must not change merged output");
        let (hits_after, _, _) = crate::depcache::stats();
        assert_eq!(hits_before, hits_after, "version bump must miss the cache");
        assert!(dep_product_file(&app, "2.0.0").is_file());
        let third = merged_debug(&entry);
        assert_eq!(second, third);
        let (hits_final, _, _) = crate::depcache::stats();
        assert!(hits_final > hits_after, "bumped version must hit after repopulation");
        let _ = std::fs::remove_dir_all(app.parent().unwrap());
    }

    #[test]
    fn depcache_corrupt_product_falls_back() {
        let _serial = DEP_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (_guard, _cache) = testkit::isolate_cache("depcorrupt");
        crate::depcache::reset_stats();
        plant_default_prelude();
        let (_g, entry, app, _dep) = depcache_fixture("corrupt", "1.0.0");
        let first = merged_debug(&entry);
        let path = dep_product_file(&app, "1.0.0");
        assert!(path.is_file());
        std::fs::write(&path, b"not a dep product").unwrap();
        let second = merged_debug(&entry);
        assert_eq!(first, second, "corrupt cache must fall back to a full build");
        let valid = std::fs::read(&path).unwrap();
        std::fs::write(&path, &valid[..valid.len() / 2]).unwrap();
        let third = merged_debug(&entry);
        assert_eq!(first, third, "truncated cache must fall back to a full build");
        let _ = std::fs::remove_dir_all(app.parent().unwrap());
    }

    #[test]
    fn depcache_registry_dep_hits_without_network() {
        let _serial = DEP_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (_guard, _cache) = testkit::isolate_cache("depreg");
        crate::depcache::reset_stats();
        let server = start_widget_server();
        plant_prelude_cache(&server.base);
        let root = registry_app("dep", &server.base);
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let lock = crate::deplock::ProjectDepLock::resolve(&root, &cfg).unwrap();
        lock.write(&root).unwrap();
        let entry = root.join("src").join("main.rnx");
        let first = merged_debug(&entry);
        assert!(!first.is_empty());
        let served = server.requests().len();
        assert!(served > 0);
        let product = crate::depcache::product_path(
            &root,
            "@acme/widget",
            "1.2.0",
            &crate::depcache::dep_toolchain_hash(None),
        );
        assert!(product.is_file(), "{}", product.display());
        let (hits_before, _, _) = crate::depcache::stats();
        let second = merged_debug(&entry);
        assert_eq!(first, second);
        assert_eq!(
            server.requests().len(),
            served,
            "hit path must not touch the registry"
        );
        let (hits_after, _, _) = crate::depcache::stats();
        assert!(hits_after > hits_before, "registry dep must restore from cache");
        drop(root);
    }

    #[test]
    fn global_products_survive_project_cache_wipe() {
        let _serial = DEP_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (_guard, _cache) = testkit::isolate_cache("globwipe");
        crate::depcache::reset_stats();
        crate::products::reset_stats();
        let server = start_widget_server();
        plant_prelude_cache(&server.base);
        let root = registry_app("glob", &server.base);
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let lock = crate::deplock::ProjectDepLock::resolve(&root, &cfg).unwrap();
        lock.write(&root).unwrap();
        let entry = root.join("src").join("main.rnx");
        let first = merged_debug(&entry);
        assert!(!first.is_empty());
        let served = server.requests().len();
        assert!(served > 0);
        let (files, _) = crate::products::products_usage();
        assert!(files > 0, "build must mirror dep products into the global store");
        std::fs::remove_dir_all(crate::cache::project_cache_dir(&root)).unwrap();
        assert!(!crate::cache::project_cache_dir(&root).exists());
        let (hits_before, _, _) = crate::depcache::stats();
        let second = merged_debug(&entry);
        assert_eq!(first, second);
        let (hits_after, _, _) = crate::depcache::stats();
        assert!(hits_after > hits_before, "wiped project cache must restore from global products");
        assert_eq!(
            server.requests().len(),
            served,
            "global hit path must not touch the registry"
        );
        drop(root);
    }

    #[test]
    fn global_products_corrupt_falls_back_and_heals() {
        let _serial = DEP_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (_guard, _cache) = testkit::isolate_cache("globcorrupt");
        crate::depcache::reset_stats();
        crate::products::reset_stats();
        let server = start_widget_server();
        plant_prelude_cache(&server.base);
        let root = registry_app("globbad", &server.base);
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let lock = crate::deplock::ProjectDepLock::resolve(&root, &cfg).unwrap();
        lock.write(&root).unwrap();
        let entry = root.join("src").join("main.rnx");
        let first = merged_debug(&entry);
        assert!(!first.is_empty());
        for path in crate::products::product_files() {
            std::fs::write(&path, b"corrupt").unwrap();
        }
        std::fs::remove_dir_all(crate::cache::project_cache_dir(&root)).unwrap();
        let second = merged_debug(&entry);
        assert_eq!(first, second, "corrupt global products must fall back to a full build");
        for path in crate::products::product_files() {
            assert!(
                crate::products::read_product_file(&path).is_some(),
                "repopulation must heal corrupt entries"
            );
        }
        drop(root);
    }

    #[test]
    fn global_products_entry_change_invalidates() {
        let _serial = DEP_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (_guard, _cache) = testkit::isolate_cache("globentry");
        crate::depcache::reset_stats();
        crate::products::reset_stats();
        let server = start_widget_server();
        plant_prelude_cache(&server.base);
        let root = registry_app("globinv", &server.base);
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let lock = crate::deplock::ProjectDepLock::resolve(&root, &cfg).unwrap();
        lock.write(&root).unwrap();
        let entry = root.join("src").join("main.rnx");
        let first = merged_debug(&entry);
        assert!(!first.is_empty());
        let manifest = root.join("Project.config");
        let mut text = std::fs::read_to_string(&manifest).unwrap();
        text.push('\n');
        std::fs::write(&manifest, &text).unwrap();
        std::fs::remove_dir_all(crate::cache::project_cache_dir(&root)).unwrap();
        let (hits_before, _, _) = crate::depcache::stats();
        let second = merged_debug(&entry);
        assert_eq!(first, second);
        let (hits_after, _, _) = crate::depcache::stats();
        assert_eq!(hits_before, hits_after, "changed entry manifest must miss global products");
        let third = merged_debug(&entry);
        assert_eq!(second, third);
        let (hits_final, _, _) = crate::depcache::stats();
        assert!(hits_final > hits_after, "repopulation must hit again");
        let widget_files: Vec<_> = crate::products::product_files()
            .into_iter()
            .filter(|path| path.to_string_lossy().contains("@acme/widget"))
            .collect();
        assert_eq!(widget_files.len(), 2, "distinct dep sets shard into distinct files");
        drop(root);
    }

    #[test]
    fn floating_range_never_populates_global() {
        let _serial = DEP_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (_guard, _cache) = testkit::isolate_cache("globfloat");
        crate::depcache::reset_stats();
        crate::products::reset_stats();
        let server = start_widget_server();
        plant_prelude_cache(&server.base);
        let root = registry_app("globfl", &server.base);
        let entry = root.join("src").join("main.rnx");
        let err = match ModuleGraph::build(&entry) {
            Ok(_) => panic!("a floating range without a lock must fail"),
            Err(e) => e,
        };
        assert_eq!(err.code, Code::E115);
        assert!(err.message.contains("rnx lock"), "{}", err.message);
        let widget_files: Vec<_> = crate::products::product_files()
            .into_iter()
            .filter(|path| path.to_string_lossy().contains("@acme/widget"))
            .collect();
        assert!(widget_files.is_empty(), "a floating range without a lock fails before populating");
        drop(root);
    }

    #[test]
    fn fetch_precompile_populates_global_without_build() {
        let _serial = DEP_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (_guard, _cache) = testkit::isolate_cache("globpre");
        crate::depcache::reset_stats();
        crate::products::reset_stats();
        let server = start_widget_server();
        plant_prelude_cache(&server.base);
        let root = registry_app("globpre", &server.base);
        let cfg = ProjectConfig::load_from_dir(&root).unwrap().unwrap();
        let lock = crate::deplock::ProjectDepLock::resolve(&root, &cfg).unwrap();
        lock.write(&root).unwrap();
        let report = crate::products::precompile_scope(&root);
        assert_eq!(report.projects, 1);
        assert_eq!(report.entries, 1);
        assert!(report.populated > 0, "precompile must populate global products");
        let served = server.requests().len();
        assert!(served > 0);
        crate::depcache::reset_stats();
        let entry = root.join("src").join("main.rnx");
        let merged = merged_debug(&entry);
        assert!(!merged.is_empty());
        let (hits, _, _) = crate::depcache::stats();
        assert!(hits > 0, "first build after precompile must restore from global products");
        assert_eq!(
            server.requests().len(),
            served,
            "precompiled build must not touch the registry"
        );
        drop(root);
    }

    struct EnvVarGuard {
        key: &'static str,
        prev: Option<String>,
    }

    impl EnvVarGuard {
        fn set(key: &'static str, val: &str) -> Self {
            let prev = std::env::var(key).ok();
            unsafe {
                std::env::set_var(key, val);
            }
            EnvVarGuard { key, prev }
        }
    }

    impl Drop for EnvVarGuard {
        fn drop(&mut self) {
            unsafe {
                match &self.prev {
                    Some(v) => std::env::set_var(self.key, v),
                    None => std::env::remove_var(self.key),
                }
            }
        }
    }

    fn std_install_tree(
        full: &str,
        version: &str,
        main_rnx: &str,
    ) -> (String, Vec<(String, Vec<u8>)>, String) {
        let (manifest, pairs, digest, _, _) =
            testkit::fixture_tree_with_main(full, version, main_rnx.as_bytes());
        (manifest, pairs, digest)
    }

    struct StdInstallServer {
        base: String,
        log: std::sync::Arc<std::sync::Mutex<Vec<(String, String)>>>,
    }

    impl StdInstallServer {
        fn requests(&self) -> Vec<(String, String)> {
            self.log.lock().unwrap_or_else(|e| e.into_inner()).clone()
        }
    }

    fn start_std_install_server() -> StdInstallServer {
        start_std_install_server_broken(None)
    }

    fn start_std_install_server_broken(broken_top: Option<&str>) -> StdInstallServer {
        use std::io::{Read, Write};
        let pin = env!("CARGO_PKG_VERSION");
        let mut balls: BTreeMap<(String, String), (String, Vec<(String, Vec<u8>)>, String)> =
            BTreeMap::new();
        for full in crate::stdlib_seed::std_package_names() {
            let top = full.strip_prefix("@std/").unwrap_or(&full);
            let main = if Some(top) == broken_top {
                "import { missing } from \"./src/missing\";\nexport fn hello(): Int { return missing(); }\n".to_string()
            } else if full == PRELUDE_SPEC {
                testkit::minimal_prelude_source().to_string()
            } else if top == "time" {
                "export fn tick(): Int { return 1; }\nexport fn hello(): Int { return 1; }\n".to_string()
            } else {
                "export fn hello(): Int { return 1; }\n".to_string()
            };
            let (manifest, pairs, digest) = std_install_tree(&full, pin, &main);
            balls.insert((full, pin.to_string()), (manifest, pairs, digest));
        }
        let nodes: Vec<String> = balls
            .iter()
            .map(|((full, version), (_, _, digest))| testkit::node_json(full, version, digest, false))
            .collect();
        let resolve_body = testkit::resolve_json_static(&nodes);
        let balls = std::sync::Arc::new(balls);
        let log: std::sync::Arc<std::sync::Mutex<Vec<(String, String)>>> =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen = log.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else {
                    continue;
                };
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                loop {
                    match stream.read(&mut byte) {
                        Ok(0) => break,
                        Ok(_) => head.push(byte[0]),
                        Err(_) => break,
                    }
                    if head.ends_with(b"\r\n\r\n") || head.len() > 65536 {
                        break;
                    }
                }
                let text = String::from_utf8_lossy(&head).into_owned();
                let mut lines = text.lines();
                let request = lines.next().unwrap_or_default().to_string();
                let mut parts = request.split_whitespace();
                let method = parts.next().unwrap_or_default().to_string();
                let path = parts.next().unwrap_or_default().to_string();
                seen.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push((method.clone(), path.clone()));
                let route = path.split('?').next().unwrap_or_default().to_string();
                let mut respond = |status: u16, body: &[u8], json: bool| {
                    let text = format!(
                        "HTTP/1.1 {status} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        if status == 200 { "OK" } else { "Error" },
                        if json { "application/json" } else { "application/octet-stream" },
                        body.len()
                    );
                    let _ = stream.write_all(text.as_bytes());
                    let _ = stream.write_all(body);
                    let _ = stream.flush();
                };
                if method == "GET" && route == "/api/version" {
                    respond(200, b"{\"spec\": 0}", true);
                } else if method == "POST" && route == "/api/v0/resolve" {
                    respond(200, resolve_body.as_bytes(), true);
                } else if method == "GET" && route.ends_with("/chunks") {
                    let hit = route.find("@std/").and_then(|i| {
                        route[i..].strip_suffix("/chunks").and_then(|key| {
                            key.rsplit_once('@').and_then(|(full, version)| {
                                balls.get(&(full.to_string(), version.to_string())).cloned()
                            })
                        })
                    });
                    match hit {
                        Some((manifest, _, _)) => respond(200, manifest.as_bytes(), true),
                        None => respond(404, b"{}", true),
                    }
                } else if method == "GET" && route.contains("/chunk/") {
                    let hash = route.rsplit('/').next().unwrap_or_default();
                    let hit = balls.values().flat_map(|(_, pairs, _)| pairs).find(|(h, _)| h == hash).map(|(_, b)| b.clone());
                    match hit {
                        Some(bytes) => respond(200, &bytes, false),
                        None => respond(404, b"{}", true),
                    }
                } else {
                    respond(404, b"{}", true);
                }
            }
        });
        StdInstallServer { base, log }
    }

    fn std_install_app(tag: &str) -> crate::scratch::Scratch {
        let root = crate::scratch::dir(&format!("stdapp-{tag}"));
        std::fs::create_dir_all(root.join("src")).unwrap();
        let pin = env!("CARGO_PKG_VERSION");
        std::fs::write(
            root.join("Project.config"),
            format!(
                "export default {{\n    project: {{\n        name: \"app\",\n        version: \"0.1.0\"\n    }},\n    dependencies: {{\n        \"@std/time\": {{ version: \"{pin}\" }}\n    }}\n}}\n"
            ),
        )
        .unwrap();
        std::fs::write(
            root.join("src").join("main.rnx"),
            "import { tick } from \"@std/time\";\nfn Main(): Int { return tick(); }\n",
        )
        .unwrap();
        root
    }

    fn try_seed_from_env() -> Result<crate::stdlib_seed::StdSeedReport, diagnostics::Diagnostic> {
        let (default, overrides) = crate::stdlib_seed::std_registry_from_env();
        crate::stdlib_seed::seed_stdlib_cache(default.as_ref(), &overrides)
    }

    fn seed_from_env() -> crate::stdlib_seed::StdSeedReport {
        try_seed_from_env().unwrap()
    }

    #[test]
    fn install_cold_build_populates_but_never_hits() {
        let _serial = DEP_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (_guard, _dir) = testkit::isolate_cache("stdcold");
        crate::depcache::reset_stats();
        crate::products::reset_stats();
        crate::stdvfs::clear();
        let server = start_std_install_server();
        let _reg = EnvVarGuard::set("RNX_REGISTRY", &server.base);
        let seed = match try_seed_from_env() {
            Ok(report) => report,
            Err(e) => {
                eprintln!("cold requests: {:#?}", server.requests());
                panic!("seed failed: {e}");
            }
        };
        assert_eq!(seed.packages.len(), crate::stdlib_seed::std_seed_tops().len());
        let root = std_install_app("cold");
        let entry = root.join("src").join("main.rnx");
        let first = merged_debug(&entry);
        assert!(first.contains("Int(1)"), "{first}");
        let (hits, _, _) = crate::depcache::stats();
        assert_eq!(hits, 0, "cold build with no precompile must not restore anything");
        drop(root);
    }

    #[test]
    fn install_flow_warms_std_products_and_later_build_hits() {
        let _serial = DEP_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (_guard, _dir) = testkit::isolate_cache("stdinstall");
        crate::depcache::reset_stats();
        crate::products::reset_stats();
        crate::stdvfs::clear();
        let server = start_std_install_server();
        let _reg = EnvVarGuard::set("RNX_REGISTRY", &server.base);
        let seed = seed_from_env();
        assert_eq!(seed.packages.len(), crate::stdlib_seed::std_seed_tops().len());
        assert!(crate::products::product_files().is_empty());
        let start = std::time::Instant::now();
        let pre = crate::products::precompile_std().expect("standalone std precompile");
        let cost = start.elapsed();
        eprintln!(
            "std precompile: populated={} entries={} projects={} cost={}ms",
            pre.populated,
            pre.entries,
            pre.projects,
            cost.as_millis()
        );
        assert_eq!(pre.projects, 1);
        assert_eq!(pre.entries, 1);
        assert!(pre.populated > 0, "precompile must populate global std products");
        assert!(
            !crate::products::std_scaffold_dir().exists(),
            "scaffold project must be removed after precompile"
        );
        let (files, _) = crate::products::products_usage();
        assert!(files > 0, "precompile must leave product files behind");
        for path in crate::products::product_files() {
            assert!(
                crate::products::read_product_file(&path).is_some(),
                "warmed product must decode: {}",
                path.display()
            );
            let dir = path.parent().expect("product dir");
            let lines = crate::products::manifest_lines(dir).expect("product manifest");
            assert_eq!(lines.len(), 9);
            assert!(lines[0].starts_with("@std/"));
            assert!(crate::products::exact_pin(&lines[1], &lines[3]));
        }
        let (sum_files, sum_pkgs) =
            crate::products::std_products_summary().expect("std products summary");
        assert_eq!(sum_files, files);
        assert!(sum_pkgs > 0);
        let served = server.requests().len();
        assert!(served > 0);
        let root = std_install_app("warmed");
        let entry = root.join("src").join("main.rnx");
        crate::depcache::reset_stats();
        let first = merged_debug(&entry);
        assert!(first.contains("Int(1)"), "{first}");
        let (hits, _, _) = crate::depcache::stats();
        assert!(hits > 0, "later build must restore install-warmed std products");
        assert_eq!(
            server.requests().len(),
            served,
            "warmed build must not touch the registry"
        );
        crate::depcache::reset_stats();
        let second = merged_debug(&entry);
        assert_eq!(first, second);
        let (_, memo_hits, _) = crate::depcache::stats();
        assert!(memo_hits > 0, "repeat build must resolve through the restored memo");
        drop(root);
    }

    #[test]
    fn precompile_std_without_seed_is_fail_open() {
        let _serial = DEP_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (_guard, _dir) = testkit::isolate_cache("stdoffpre");
        crate::products::reset_stats();
        crate::stdvfs::clear();
        let err = crate::products::precompile_std().unwrap_err();
        assert!(err.contains("pin"), "{err}");
        assert!(crate::products::product_files().is_empty());
        assert!(!crate::products::std_scaffold_dir().exists());
        assert_eq!(crate::products::std_products_summary(), None);
    }

    #[test]
    fn precompile_std_dead_registry_uses_seeded_store() {
        let _serial = DEP_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (_guard, _dir) = testkit::isolate_cache("stddeadpre");
        crate::depcache::reset_stats();
        crate::products::reset_stats();
        crate::stdvfs::clear();
        let server = start_std_install_server();
        let _reg = EnvVarGuard::set("RNX_REGISTRY", &server.base);
        let seed = seed_from_env();
        assert!(!seed.packages.is_empty());
        drop(_reg);
        let _dead = EnvVarGuard::set("RNX_REGISTRY", "http://127.0.0.1:9");
        let pre = crate::products::precompile_std().expect("must not fail hard offline");
        assert_eq!(pre.entries, 1);
        assert_eq!(
            pre.populated,
            crate::stdlib_seed::std_seed_tops().len() as u64,
            "a seeded store serves the offline build from verified cached bytes"
        );
        assert!(!crate::products::product_files().is_empty());
        assert!(!crate::products::std_scaffold_dir().exists());
    }

    #[test]
    fn precompile_std_isolates_a_broken_package() {
        let _serial = DEP_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (_guard, _dir) = testkit::isolate_cache("stdbrokenpre");
        crate::depcache::reset_stats();
        crate::products::reset_stats();
        crate::stdvfs::clear();
        let server = start_std_install_server_broken(Some("fs"));
        let _reg = EnvVarGuard::set("RNX_REGISTRY", &server.base);
        let seed = seed_from_env();
        assert!(!seed.packages.is_empty());
        drop(_reg);
        let _dead = EnvVarGuard::set("RNX_REGISTRY", "http://127.0.0.1:9");
        let pre = crate::products::precompile_std().expect("one broken package must not fail the rest");
        let tops = crate::stdlib_seed::std_seed_tops().len();
        assert_eq!(pre.entries, tops - 1, "every healthy top still precompiles");
        assert_eq!(pre.failures.len(), 1, "{:?}", pre.failures);
        assert!(
            pre.failures[0].contains("`@std/fs`"),
            "failure must name the broken package: {}",
            pre.failures[0]
        );
        assert!(
            pre.failures[0].contains("cannot resolve module `./src/missing`"),
            "failure must carry the build error: {}",
            pre.failures[0]
        );
        assert!(pre.populated > 0);
        assert!(!crate::products::product_files().is_empty());
        assert!(!crate::products::std_scaffold_dir().exists());
    }

    #[test]
    fn depcache_hit_vs_miss_timing() {
        let _serial = DEP_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (_guard, _cache) = testkit::isolate_cache("deptime");
        crate::depcache::reset_stats();
        plant_default_prelude();
        let base = crate::scratch::dir("deptime");
        let app = base.join("app");
        let dep = base.join("libs").join("wide");
        std::fs::create_dir_all(app.join("src")).unwrap();
        std::fs::create_dir_all(dep.join("src")).unwrap();
        std::fs::write(
            dep.join("Project.config"),
            "export default {\n    project: {\n        name: \"wide\",\n        version: \"1.0.0\"\n    }\n}\n",
        )
        .unwrap();
        let mut imports = String::new();
        let mut calls = String::new();
        for i in 0..24 {
            imports.push_str(&format!("import {{ f{i} }} from \"wide/mod{i}\";\n"));
            calls.push_str(&format!("    acc = acc + f{i}();\n"));
            std::fs::write(
                dep.join("src").join(format!("mod{i}.rnx")),
                format!("export fn f{i}(): Int {{ return {i}; }}\n"),
            )
            .unwrap();
        }
        std::fs::write(
            dep.join("src").join("main.rnx"),
            "export fn wide_entry(): Int { return 0; }\n",
        )
        .unwrap();
        std::fs::write(
            app.join("Project.config"),
            "export default {\n    project: {\n        name: \"app\",\n        version: \"0.1.0\"\n    },\n    dependencies: {\n        \"wide\": \"../libs/wide\"\n    }\n}\n",
        )
        .unwrap();
        std::fs::write(
            app.join("src").join("main.rnx"),
            format!("{imports}fn Main(): Int {{\n    let acc: Int = 0;\n{calls}    return acc;\n}}\n"),
        )
        .unwrap();
        let entry = app.join("src").join("main.rnx");
        let start = std::time::Instant::now();
        let first = merged_debug(&entry);
        let miss = start.elapsed();
        let start = std::time::Instant::now();
        let second = merged_debug(&entry);
        let hit = start.elapsed();
        assert_eq!(first, second);
        let (hits, memo_hits, _) = crate::depcache::stats();
        eprintln!(
            "depcache timing: miss={}ms hit={}ms hits={hits} memo_hits={memo_hits}",
            miss.as_millis(),
            hit.as_millis()
        );
    }

    fn par_fixture(tag: &str, files: &[(&str, &str)]) -> (crate::scratch::Scratch, PathBuf) {
        let base = crate::scratch::dir(&format!("parmod-{tag}"));
        for (name, src) in files {
            let p = base.join(name);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, src).unwrap();
        }
        let entry = base.join("main.rnx");
        (base, entry)
    }

    fn collected(entry: &Path, jobs: Option<usize>) -> Result<String, String> {
        let graph = match jobs {
            Some(j) => ModuleGraph::build_collecting_extra_parallel(entry, &[], j),
            None => ModuleGraph::build_collecting(entry),
        };
        match graph {
            Ok(g) => {
                let mut files = String::new();
                for f in &g.files {
                    files.push_str(&format!("{}|{}|{:?}\n", f.path.display(), f.key, f.kind));
                }
                Ok(format!("{files}{:?}", g.resolve()))
            }
            Err(e) => Err(format!("{e:?}")),
        }
    }

    fn assert_parallel_matches_sequential(tag: &str, files: &[(&str, &str)]) {
        let (_guard, _cache) = testkit::isolate_cache(&format!("parmod-{tag}"));
        plant_default_prelude();
        let (_g, entry) = par_fixture(tag, files);
        let expect = collected(&entry, None);
        for jobs in [0, 1, 2, 8] {
            assert_eq!(collected(&entry, Some(jobs)), expect, "tag={tag} jobs={jobs}");
        }
        match tag {
            "dia" | "cyc" => assert!(expect.is_ok(), "tag={tag}: {expect:?}"),
            _ => assert!(expect.is_err(), "tag={tag}: {expect:?}"),
        }
    }

    #[test]
    fn parallel_matches_sequential_diamond() {
        assert_parallel_matches_sequential(
            "dia",
            &[
                (
                    "main.rnx",
                    "import { a } from \"./a\";\nimport { b } from \"./b\";\nfn Main(): Int { return a() + b(); }\n",
                ),
                (
                    "a.rnx",
                    "import { c } from \"./c\";\nexport fn a(): Int { return c() + 1; }\n",
                ),
                (
                    "b.rnx",
                    "import { c } from \"./c\";\nexport fn b(): Int { return c() + 2; }\n",
                ),
                ("c.rnx", "export fn c(): Int { return 10; }\n"),
            ],
        );
    }

    #[test]
    fn parallel_matches_sequential_cycle() {
        assert_parallel_matches_sequential(
            "cyc",
            &[
                ("main.rnx", "import { a } from \"./a\";\nfn Main(): Int { return a(); }\n"),
                (
                    "a.rnx",
                    "import { b } from \"./b\";\nexport fn a(): Int { return b() + 1; }\n",
                ),
                (
                    "b.rnx",
                    "import { a } from \"./a\";\nexport fn b(): Int { return a() + 1; }\n",
                ),
            ],
        );
    }

    #[test]
    fn parallel_matches_sequential_errors() {
        assert_parallel_matches_sequential(
            "errmix",
            &[
                (
                    "main.rnx",
                    "import { x } from \"./bad\";\nimport { y } from \"./fatal\";\nfn Main(): Int { return x() + y(); }\n",
                ),
                ("bad.rnx", "export fn x(: Int { return ;;; broken (((\n"),
                (
                    "fatal.rnx",
                    "import { z } from \"./nonexistent\";\nexport fn y(): Int { return z(); }\n",
                ),
            ],
        );
        let (_guard, _cache) = testkit::isolate_cache("parmod-errtwo");
        plant_default_prelude();
        let (_g, entry) = par_fixture(
            "errtwo",
            &[
                (
                    "main.rnx",
                    "import { x } from \"./fa\";\nimport { y } from \"./fb\";\nfn Main(): Int { return x() + y(); }\n",
                ),
                (
                    "fa.rnx",
                    "import { z } from \"./missing_a\";\nexport fn x(): Int { return z(); }\n",
                ),
                (
                    "fb.rnx",
                    "import { z } from \"./missing_b\";\nexport fn y(): Int { return z(); }\n",
                ),
            ],
        );
        let expect = collected(&entry, None);
        assert!(matches!(&expect, Err(e) if e.contains("missing_a")), "{expect:?}");
        for jobs in [0, 1, 2, 8] {
            assert_eq!(collected(&entry, Some(jobs)), expect, "jobs={jobs}");
        }
    }

    #[test]
    fn parallel_parse_timing() {
        let (_guard, _cache) = testkit::isolate_cache("parmod-time");
        plant_default_prelude();
        let base = crate::scratch::dir("parmod");
        let n = 48;
        let per = 20;
        let mut imports = String::new();
        let mut calls = String::new();
        for i in 0..n {
            imports.push_str(&format!("import {{ g{i}_0 }} from \"./m{i}\";\n"));
            calls.push_str(&format!("    acc = acc + g{i}_0(acc);\n"));
            let mut body = String::new();
            for k in 0..per {
                body.push_str(&format!(
                    "export fn g{i}_{k}(x: Int): Int {{\n    let y: Int = x + {k};\n    return y * {i} + {k};\n}}\n"
                ));
            }
            std::fs::write(base.join(format!("m{i}.rnx")), body).unwrap();
        }
        std::fs::write(
            base.join("main.rnx"),
            format!("{imports}fn Main(): Int {{\n    let acc: Int = 0;\n{calls}    return acc;\n}}\n"),
        )
        .unwrap();
        let entry = base.join("main.rnx");
        let start = std::time::Instant::now();
        let seq = collected(&entry, None);
        let seq_ms = start.elapsed();
        let start = std::time::Instant::now();
        let par2 = collected(&entry, Some(2));
        let par2_ms = start.elapsed();
        let start = std::time::Instant::now();
        let par = collected(&entry, Some(8));
        let par_ms = start.elapsed();
        assert_eq!(par2, seq);
        assert_eq!(par, seq);
        assert!(matches!(&seq, Ok(_)), "{seq:?}");
        eprintln!(
            "parallel lex_parse: seq={}ms par2={}ms par8={}ms",
            seq_ms.as_millis(),
            par2_ms.as_millis(),
            par_ms.as_millis()
        );
    }

    fn plant_stock_std() -> testkit::VendorDirGuard {
        crate::stdvfs::clear();
        testkit::set_vendor_dir(Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../stdlib/src"
        )))
    }

    fn graph_keys(graph: &ModuleGraph) -> Vec<String> {
        let mut keys: Vec<String> = graph.files.iter().map(|f| f.key.clone()).collect();
        keys.sort();
        keys.dedup();
        keys
    }

    #[test]
    fn prelude_prune_hello_world_skips_unused_targets() {
        let _guard = testkit::isolate_cache("prunehello");
        let _vendor = plant_stock_std();
        let graph = ModuleGraph::from_source_graph(
            "fn Main(): Int { println!(\"hi\"); return 0; }\n",
        )
        .unwrap();
        let keys = graph_keys(&graph);
        assert_eq!(
            keys,
            vec![
                "",
                "std.async",
                "std.bytes",
                "std.env",
                "std.foundation",
                "std.fs",
                "std.io",
                "std.prelude",
                "std.sync"
            ],
            "graph files: {:?}",
            graph
                .files
                .iter()
                .map(|f| f.path.display().to_string())
                .collect::<Vec<_>>()
        );
        let merged = graph.resolve_owned().unwrap();
        assert!(
            merged.decls.iter().any(|d| matches!(
                &d.node,
                A::Decl::Class { name, .. } if &**name == "std.prelude.Int"
            )),
            "foundation Int missing from merged module"
        );
    }

    #[test]
    fn prelude_prune_keeps_targets_whose_names_are_referenced() {
        let _guard = testkit::isolate_cache("prunekeep");
        let _vendor = plant_stock_std();
        let graph = ModuleGraph::from_source_graph(
            "fn Main(): Int { let d: Date = new Date(); return 0; }\n",
        )
        .unwrap();
        assert!(
            graph_keys(&graph).contains(&"std.time".to_string()),
            "Date referenced but std.time pruned: {:?}",
            graph_keys(&graph)
        );
        let merged = graph.resolve_owned().unwrap();
        assert!(
            merged.decls.iter().any(|d| matches!(
                &d.node,
                A::Decl::Class { name, .. } if &**name == "std.time.Date"
            )),
            "std.time.Date missing from merged module"
        );
        let graph = ModuleGraph::from_source_graph(
            "async fn work(): Int { return 1; }\nfn Main(): Int { return 0; }\n",
        )
        .unwrap();
        assert!(
            graph_keys(&graph).contains(&"std.async".to_string()),
            "async fn present but std.async pruned: {:?}",
            graph_keys(&graph)
        );
        graph.resolve_owned().unwrap();
    }

    #[test]
    fn prelude_prune_ambient_rnx_keeps_env() {
        let (_guard, _cache) = testkit::isolate_cache("prunernx");
        let _vendor = plant_stock_std();
        let (_g, entry) = par_fixture(
            "prunernx",
            &[(
                "main.rnx",
                "fn Main(): Int {\n    let cwd = rnx.cwd();\n    return cwd.length();\n}\n",
            )],
        );
        let graph = ModuleGraph::build_collecting(&entry).unwrap();
        let keys = graph_keys(&graph);
        assert!(
            keys.contains(&"std.env".to_string()),
            "ambient rnx but std.env pruned: {keys:?}"
        );
        let merged = graph.resolve_owned().unwrap();
        assert!(
            merged.decls.iter().any(|d| matches!(
                &d.node,
                A::Decl::Class { name, .. } if &**name == "std.env.RnxHost"
            )),
            "RnxHost missing from merged module"
        );
        let graph = ModuleGraph::build_collecting_extra_parallel(&entry, &[], 2).unwrap();
        let keys = graph_keys(&graph);
        assert!(
            keys.contains(&"std.env".to_string()),
            "parallel path pruned std.env: {keys:?}"
        );
        graph.resolve_owned().unwrap();
        let (_g, entry) = par_fixture("prunernxexit", &[("main.rnx", "rnx.exit(3);\n")]);
        let graph = ModuleGraph::build_collecting(&entry).unwrap();
        let keys = graph_keys(&graph);
        assert!(
            keys.contains(&"std.env".to_string()),
            "top-level rnx.exit but std.env pruned: {keys:?}"
        );
        graph.resolve_owned().unwrap();
    }

    #[test]
    fn prelude_prune_unused_import_program_still_resolves() {
        let (_guard, _cache) = testkit::isolate_cache("pruneunused");
        let _vendor = plant_stock_std();
        let (_g, entry) = par_fixture(
            "pruneunused",
            &[(
                "main.rnx",
                "import { File } from \"@std/fs\";\nfn Main(): Int { println!(\"x\"); return 0; }\n",
            )],
        );
        let graph = ModuleGraph::build_collecting(&entry).unwrap();
        let keys = graph_keys(&graph);
        assert!(keys.contains(&"std.fs".to_string()), "explicit import pruned: {keys:?}");
        assert!(!keys.contains(&"std.time".to_string()), "unused target loaded: {keys:?}");
        assert!(!keys.contains(&"std.log".to_string()), "unused target loaded: {keys:?}");
        let iso = graph.isolation_errors();
        assert!(iso.is_empty(), "isolation errors changed: {iso:?}");
        graph.resolve_owned().unwrap();
        let graph = ModuleGraph::build_collecting_extra_parallel(&entry, &[], 2).unwrap();
        let keys = graph_keys(&graph);
        assert!(!keys.contains(&"std.time".to_string()), "parallel path loaded std.time: {keys:?}");
        assert!(!keys.contains(&"std.log".to_string()), "parallel path loaded std.log: {keys:?}");
        graph.resolve_owned().unwrap();
    }

    #[test]
    fn prelude_prune_pure_compute_skips_io_tree() {
        let _guard = testkit::isolate_cache("prunepure");
        let _vendor = plant_stock_std();
        let graph = ModuleGraph::from_source_graph(
            "fn Main(): Int { let x: Int = 40 + 2; return x; }\n",
        )
        .unwrap();
        let keys = graph_keys(&graph);
        for dropped in ["std.io", "std.fs", "std.bytes", "std.sync", "std.env", "std.async"] {
            assert!(
                !keys.iter().any(|k| k == dropped),
                "{dropped} kept for pure compute: {keys:?}"
            );
        }
        assert!(keys.contains(&"std.foundation".to_string()), "foundation pruned: {keys:?}");
        assert!(keys.contains(&"std.prelude".to_string()), "prelude pruned: {keys:?}");
        let merged = graph.resolve_owned().unwrap();
        assert!(
            merged.decls.iter().any(|d| matches!(
                &d.node,
                A::Decl::Class { name, .. } if &**name == "std.prelude.Int"
            )),
            "foundation Int missing from merged module"
        );
    }

    #[test]
    fn prelude_prune_force_keep_io_restores_io_tree() {
        let _guard = testkit::isolate_cache("pruneforcekeep");
        let _vendor = plant_stock_std();
        let keep: BTreeSet<String> = ["io".to_string()].into_iter().collect();
        let graph = ModuleGraph::from_source_graph_with_keep(
            "fn Main(): Int { let x: Int = 40 + 2; return x; }\n",
            &keep,
        )
        .unwrap();
        let keys = graph_keys(&graph);
        for kept in ["std.io", "std.fs", "std.bytes", "std.sync", "std.env", "std.async"] {
            assert!(keys.iter().any(|k| k == kept), "{kept} missing under force_keep: {keys:?}");
        }
        graph.resolve_owned().unwrap();
    }

    #[test]
    fn prelude_prune_io_file_builders_default_prune_and_keepset() {
        let (_guard, _cache) = testkit::isolate_cache("pruneiofile");
        let _vendor = plant_stock_std();
        let (_g, entry) = par_fixture(
            "pruneiofile",
            &[("main.rnx", "fn Main(): Int { return 42; }\n")],
        );
        let keep: BTreeSet<String> = ["io".to_string()].into_iter().collect();
        let graph = ModuleGraph::build_collecting(&entry).unwrap();
        let keys = graph_keys(&graph);
        assert!(!keys.contains(&"std.io".to_string()), "seq build kept std.io: {keys:?}");
        graph.resolve_owned().unwrap();
        let graph = ModuleGraph::build_collecting_extra_with_keep(&entry, &[], &keep).unwrap();
        let keys = graph_keys(&graph);
        assert!(keys.contains(&"std.io".to_string()), "seq keep build dropped std.io: {keys:?}");
        graph.resolve_owned().unwrap();
        let graph = ModuleGraph::build_collecting_extra_parallel(&entry, &[], 2).unwrap();
        let keys = graph_keys(&graph);
        assert!(!keys.contains(&"std.io".to_string()), "parallel build kept std.io: {keys:?}");
        graph.resolve_owned().unwrap();
        let graph =
            ModuleGraph::build_collecting_extra_parallel_with_keep(&entry, &[], 2, &keep).unwrap();
        let keys = graph_keys(&graph);
        assert!(keys.contains(&"std.io".to_string()), "parallel keep build dropped std.io: {keys:?}");
        graph.resolve_owned().unwrap();
        let graph =
            ModuleGraph::build_collecting_extra_parallel_with_keep(&entry, &[], 1, &keep).unwrap();
        let keys = graph_keys(&graph);
        assert!(keys.contains(&"std.io".to_string()), "jobs=1 keep build dropped std.io: {keys:?}");
        graph.resolve_owned().unwrap();
    }
}

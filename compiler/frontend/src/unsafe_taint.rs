use crate::ast::{
    ArrayElem, AssignOp, BinOp, Block, CallArg, ClassMember, Decl, Else, Expr, FnBody,
    ForBinding, IfCond, ImportSource, InterpPart, MapEntry, MarkupChild, Module, Param, Pattern,
    RecordEntry,
    Spanned, Stmt, SwitchCase, SwitchExprBody, SwitchExprCase, Type, UnOp,
};
use crate::modules::native_import_locals;
use diagnostics::{Code, Diagnostic, Span};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::hash::{Hash, Hasher};

#[derive(Debug, Clone)]
pub struct Boundary {
    pub name: String,
    pub span: Span,
    pub direct_seeds: usize,
    pub contained: bool,
}

struct FnEntry<'a> {
    span: Span,
    is_unsafe: bool,
    body: FnBodyKind<'a>,
}

enum FnBodyKind<'a> {
    Body(&'a FnBody),
    Block(&'a Block),
}

#[derive(Clone)]
struct BlockUse {
    span: Span,
    ffi: usize,
    raw: usize,
    unsafe_calls: usize,
    arith: bool,
    unknown: bool,
    calls: BTreeSet<String>,
}

#[derive(Clone)]
struct FnUse {
    span: Span,
    fingerprint: u64,
    in_unsafe_fn: bool,
    ffi: usize,
    raw: usize,
    unsafe_calls: usize,
    arith: bool,
    calls: BTreeSet<String>,
    uncovered_ffi: Vec<(String, Span)>,
    blocks: Vec<BlockUse>,
}

impl FnUse {
    fn blank(span: Span, fingerprint: u64, in_unsafe_fn: bool) -> FnUse {
        FnUse {
            span,
            fingerprint,
            in_unsafe_fn,
            ffi: 0,
            raw: 0,
            unsafe_calls: 0,
            arith: false,
            calls: BTreeSet::new(),
            uncovered_ffi: Vec::new(),
            blocks: Vec::new(),
        }
    }

    fn direct_seeds(&self) -> usize {
        self.ffi + self.raw
    }
}

struct Facts<'a> {
    fns: BTreeMap<String, FnEntry<'a>>,
    native: BTreeSet<String>,
    unsafe_fns: BTreeSet<String>,
    by_tail: BTreeMap<String, Option<String>>,
}

fn insert_fn<'a>(facts: &mut Facts<'a>, name: String, entry: FnEntry<'a>) {
    if !facts.fns.contains_key(&name) {
        let tail = name.rsplit('.').next().unwrap_or(&name).to_string();
        match facts.by_tail.get_mut(&tail) {
            Some(slot) => *slot = None,
            None => {
                facts.by_tail.insert(tail, Some(name.clone()));
            }
        }
    }
    facts.fns.insert(name, entry);
}

#[derive(Default)]
pub struct TaintCache {
    uses: BTreeMap<String, FnUse>,
}

impl TaintCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.uses.clear();
    }
}

struct FnvHasher(u64);

impl Hasher for FnvHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
}

fn hash_arc_str(h: &mut FnvHasher, s: &std::sync::Arc<str>) {
    Hash::hash(&**s, h);
}

fn hash_span(h: &mut FnvHasher, span: Span) {
    span.start.hash(h);
    span.end.hash(h);
}

fn hash_opt<T>(h: &mut FnvHasher, value: &Option<T>, f: impl Fn(&mut FnvHasher, &T)) {
    match value {
        Some(v) => {
            1u8.hash(h);
            f(h, v);
        }
        None => 0u8.hash(h),
    }
}

fn hash_type(h: &mut FnvHasher, ty: &Type) {
    ty.path.len().hash(h);
    for p in &ty.path {
        hash_arc_str(h, p);
    }
    ty.args.len().hash(h);
    for a in &ty.args {
        hash_type(h, a);
    }
    ty.nullable.hash(h);
    hash_opt(h, &ty.fn_sig, |h, sig| {
        sig.params.len().hash(h);
        for p in &sig.params {
            hash_type(h, p);
        }
        hash_opt(h, &sig.ret, |h, r| hash_type(h, r));
    });
    ty.tuple.len().hash(h);
    for t in &ty.tuple {
        hash_type(h, t);
    }
    ty.union.len().hash(h);
    for t in &ty.union {
        hash_type(h, t);
    }
}

fn hash_param(h: &mut FnvHasher, p: &Param) {
    hash_arc_str(h, &p.name);
    hash_span(h, p.span);
    hash_opt(h, &p.ty, hash_type);
    hash_opt(h, &p.default, hash_spanned_expr);
    p.promote.hash(h);
    p.by_ref.hash(h);
    p.by_mut.hash(h);
}

fn hash_pattern(h: &mut FnvHasher, pattern: &Pattern) {
    match pattern {
        Pattern::Literal(e) => {
            0u8.hash(h);
            hash_spanned_expr(h, e);
        }
        Pattern::Range { lo, hi, inclusive } => {
            1u8.hash(h);
            hash_spanned_expr(h, lo);
            hash_spanned_expr(h, hi);
            inclusive.hash(h);
        }
        Pattern::Is(ty) => {
            2u8.hash(h);
            hash_type(h, ty);
        }
        Pattern::Enum { path, args } => {
            3u8.hash(h);
            path.len().hash(h);
            for p in path {
                hash_arc_str(h, p);
            }
            args.len().hash(h);
            for a in args {
                hash_pattern(h, a);
            }
        }
        Pattern::Wildcard => {
            4u8.hash(h);
        }
    }
}

fn hash_spanned_expr(h: &mut FnvHasher, expr: &Spanned<Expr>) {
    hash_span(h, expr.span);
    hash_expr(h, &expr.node);
}

fn hash_call_arg(h: &mut FnvHasher, arg: &CallArg) {
    hash_opt(h, &arg.name, |h, n| hash_arc_str(h, n));
    hash_spanned_expr(h, &arg.value);
}

fn hash_fn_body(h: &mut FnvHasher, body: &FnBody) {
    match body {
        FnBody::Block(b) => {
            0u8.hash(h);
            hash_block(h, b);
        }
        FnBody::Expr(e) => {
            1u8.hash(h);
            hash_spanned_expr(h, e);
        }
    }
}

fn hash_block(h: &mut FnvHasher, block: &Block) {
    block.stmts.len().hash(h);
    for s in &block.stmts {
        hash_span(h, s.span);
        hash_stmt(h, &s.node);
    }
}

fn hash_switch_case(h: &mut FnvHasher, case: &SwitchCase) {
    hash_pattern(h, &case.pattern);
    hash_opt(h, &case.guard, hash_spanned_expr);
    case.body.len().hash(h);
    for s in &case.body {
        hash_span(h, s.span);
        hash_stmt(h, &s.node);
    }
}

fn hash_switch_expr_case(h: &mut FnvHasher, case: &SwitchExprCase) {
    hash_pattern(h, &case.pattern);
    hash_opt(h, &case.guard, hash_spanned_expr);
    match &case.body {
        SwitchExprBody::Expr(e) => {
            0u8.hash(h);
            hash_spanned_expr(h, e);
        }
        SwitchExprBody::Block(b) => {
            1u8.hash(h);
            hash_block(h, b);
        }
    }
}

fn hash_stmt(h: &mut FnvHasher, stmt: &Stmt) {
    match stmt {
        Stmt::Var { mutable, is_static, is_threadlocal, name, ty, value } => {
            0u8.hash(h);
            mutable.hash(h);
            is_static.hash(h);
            is_threadlocal.hash(h);
            hash_arc_str(h, name);
            hash_opt(h, ty, hash_type);
            hash_spanned_expr(h, value);
        }
        Stmt::DestructureTuple { names, ty, value } => {
            1u8.hash(h);
            names.len().hash(h);
            for n in names {
                hash_arc_str(h, n);
            }
            hash_opt(h, ty, hash_type);
            hash_spanned_expr(h, value);
        }
        Stmt::DestructureRecord { fields, rest, value } => {
            2u8.hash(h);
            fields.len().hash(h);
            for (a, b) in fields {
                hash_arc_str(h, a);
                hash_arc_str(h, b);
            }
            hash_opt(h, rest, |h, r| hash_arc_str(h, r));
            hash_spanned_expr(h, value);
        }
        Stmt::DestructureArray { names, rest, value } => {
            3u8.hash(h);
            names.len().hash(h);
            for n in names {
                hash_arc_str(h, n);
            }
            hash_opt(h, rest, |h, r| hash_arc_str(h, r));
            hash_spanned_expr(h, value);
        }
        Stmt::Assign { target, op, value } => {
            4u8.hash(h);
            hash_spanned_expr(h, target);
            (op.clone() as u8).hash(h);
            hash_spanned_expr(h, value);
        }
        Stmt::Expr(e) => {
            5u8.hash(h);
            hash_spanned_expr(h, e);
        }
        Stmt::If { cond, then, otherwise } => {
            6u8.hash(h);
            match cond {
                IfCond::Expr(e) => {
                    0u8.hash(h);
                    hash_spanned_expr(h, e);
                }
                IfCond::Let { name, value } => {
                    1u8.hash(h);
                    hash_arc_str(h, name);
                    hash_spanned_expr(h, value);
                }
            }
            hash_block(h, then);
            hash_opt(h, otherwise, |h, e| match e {
                Else::Block(b) => {
                    0u8.hash(h);
                    hash_block(h, b);
                }
                Else::If(s) => {
                    1u8.hash(h);
                    hash_span(h, s.span);
                    hash_stmt(h, &s.node);
                }
            });
        }
        Stmt::For { binding, iter, body } => {
            7u8.hash(h);
            match binding {
                ForBinding::One(n) => {
                    0u8.hash(h);
                    hash_arc_str(h, n);
                }
                ForBinding::Many(ns) => {
                    1u8.hash(h);
                    ns.len().hash(h);
                    for n in ns {
                        hash_arc_str(h, n);
                    }
                }
            }
            hash_spanned_expr(h, iter);
            hash_block(h, body);
        }
        Stmt::While { cond, body } => {
            8u8.hash(h);
            hash_spanned_expr(h, cond);
            hash_block(h, body);
        }
        Stmt::DoWhile { body, cond } => {
            9u8.hash(h);
            hash_block(h, body);
            hash_spanned_expr(h, cond);
        }
        Stmt::Switch { scrutinee, cases, default } => {
            10u8.hash(h);
            hash_spanned_expr(h, scrutinee);
            cases.len().hash(h);
            for c in cases {
                hash_switch_case(h, c);
            }
            hash_opt(h, default, |h, stmts| {
                stmts.len().hash(h);
                for s in stmts {
                    hash_span(h, s.span);
                    hash_stmt(h, &s.node);
                }
            });
        }
        Stmt::Return(e) => {
            11u8.hash(h);
            hash_opt(h, e, hash_spanned_expr);
        }
        Stmt::Break => 12u8.hash(h),
        Stmt::Continue => 13u8.hash(h),
        Stmt::Fallthrough => 14u8.hash(h),
        Stmt::Pass => 15u8.hash(h),
        Stmt::Empty => 16u8.hash(h),
        Stmt::Assert(e) => {
            17u8.hash(h);
            hash_spanned_expr(h, e);
        }
        Stmt::Defer(b) => {
            18u8.hash(h);
            hash_block(h, b);
        }
        Stmt::Guard { name, value, otherwise } => {
            19u8.hash(h);
            hash_arc_str(h, name);
            hash_spanned_expr(h, value);
            hash_block(h, otherwise);
        }
        Stmt::Try { body, catch, finally } => {
            20u8.hash(h);
            hash_block(h, body);
            hash_opt(h, catch, |h, (n, b)| {
                hash_arc_str(h, n);
                hash_block(h, b);
            });
            hash_opt(h, finally, hash_block);
        }
        Stmt::Throw(e) => {
            21u8.hash(h);
            hash_opt(h, e, hash_spanned_expr);
        }
        Stmt::UnsafeBlock(b) => {
            22u8.hash(h);
            hash_block(h, b);
        }
        Stmt::ArenaBlock { arena, body } => {
            25u8.hash(h);
            hash_spanned_expr(h, arena);
            hash_block(h, body);
        }
        Stmt::Slot { name, body } => {
            23u8.hash(h);
            hash_arc_str(h, name);
            hash_block(h, body);
        }
        Stmt::Spread { value } => {
            24u8.hash(h);
            hash_spanned_expr(h, value);
        }
    }
}

fn hash_expr(h: &mut FnvHasher, expr: &Expr) {
    match expr {
        Expr::Ident(n) => {
            0u8.hash(h);
            hash_arc_str(h, n);
        }
        Expr::This => 1u8.hash(h),
        Expr::Super => 2u8.hash(h),
        Expr::Bool(v) => {
            3u8.hash(h);
            v.hash(h);
        }
        Expr::Null => 4u8.hash(h),
        Expr::Int(v) => {
            5u8.hash(h);
            v.hash(h);
        }
        Expr::UInt(v) => {
            6u8.hash(h);
            v.hash(h);
        }
        Expr::RegexLit { pattern, flags, .. } => {
            36u8.hash(h);
            pattern.hash(h);
            flags.hash(h);
        }
        Expr::Markup(m) => {
            37u8.hash(h);
            match &m.callee {
                Some(c) => {
                    1u8.hash(h);
                    hash_spanned_expr(h, c);
                }
                None => {
                    0u8.hash(h);
                }
            }
            m.type_args.len().hash(h);
            for t in &m.type_args {
                format!("{t:?}").hash(h);
            }
            m.self_closing.hash(h);
            m.attrs.len().hash(h);
            for attr in &m.attrs {
                hash_arc_str(h, &attr.name);
                match &attr.value {
                    Some(v) => {
                        1u8.hash(h);
                        hash_spanned_expr(h, v);
                    }
                    None => {
                        0u8.hash(h);
                    }
                }
            }
            m.children.len().hash(h);
            for child in &m.children {
                match child {
                    MarkupChild::Text { text, .. } => {
                        0u8.hash(h);
                        text.hash(h);
                    }
                    MarkupChild::Expr(x) => {
                        1u8.hash(h);
                        hash_spanned_expr(h, x);
                    }
                    MarkupChild::Element(x) => {
                        2u8.hash(h);
                        hash_spanned_expr(h, x);
                    }
                }
            }
        }
        Expr::Bytes(v) => {
            7u8.hash(h);
            v.len().hash(h);
            h.write(v);
        }
        Expr::Float(v) => {
            8u8.hash(h);
            v.to_bits().hash(h);
        }
        Expr::Interp(parts) => {
            9u8.hash(h);
            parts.len().hash(h);
            for p in parts {
                match p {
                    InterpPart::Text(t) => {
                        0u8.hash(h);
                        t.hash(h);
                    }
                    InterpPart::Expr(e) => {
                        1u8.hash(h);
                        hash_spanned_expr(h, e);
                    }
                }
            }
        }
        Expr::Array(elems) => {
            10u8.hash(h);
            elems.len().hash(h);
            for e in elems {
                let ArrayElem { spread, expr } = e;
                spread.hash(h);
                hash_spanned_expr(h, expr);
            }
        }
        Expr::Record(fields) => {
            11u8.hash(h);
            fields.len().hash(h);
            for e in fields {
                match e {
                    RecordEntry::Field(n, v) => {
                        0u8.hash(h);
                        hash_arc_str(h, n);
                        hash_spanned_expr(h, v);
                    }
                    RecordEntry::Spread(v) => {
                        1u8.hash(h);
                        hash_spanned_expr(h, v);
                    }
                }
            }
        }
        Expr::MapLiteral(entries) => {
            12u8.hash(h);
            entries.len().hash(h);
            for e in entries {
                match e {
                    MapEntry::Field(n, v) => {
                        0u8.hash(h);
                        hash_arc_str(h, n);
                        hash_spanned_expr(h, v);
                    }
                    MapEntry::Spread(v) => {
                        1u8.hash(h);
                        hash_spanned_expr(h, v);
                    }
                }
            }
        }
        Expr::Binary { op, lhs, rhs } => {
            13u8.hash(h);
            (op.clone() as u8).hash(h);
            hash_spanned_expr(h, lhs);
            hash_spanned_expr(h, rhs);
        }
        Expr::Unary { op, rhs } => {
            14u8.hash(h);
            (op.clone() as u8).hash(h);
            hash_spanned_expr(h, rhs);
        }
        Expr::Postfix { op, expr } => {
            15u8.hash(h);
            (op.clone() as u8).hash(h);
            hash_spanned_expr(h, expr);
        }
        Expr::Ternary { cond, then, otherwise } => {
            16u8.hash(h);
            hash_spanned_expr(h, cond);
            hash_spanned_expr(h, then);
            hash_spanned_expr(h, otherwise);
        }
        Expr::Coalesce { lhs, rhs } => {
            17u8.hash(h);
            hash_spanned_expr(h, lhs);
            hash_spanned_expr(h, rhs);
        }
        Expr::OptChain { base, field } => {
            18u8.hash(h);
            hash_spanned_expr(h, base);
            hash_arc_str(h, field);
        }
        Expr::OptCall { base, field, args } => {
            19u8.hash(h);
            hash_spanned_expr(h, base);
            hash_arc_str(h, field);
            args.len().hash(h);
            for a in args {
                hash_call_arg(h, a);
            }
        }
        Expr::Range { lo, hi, inclusive } => {
            20u8.hash(h);
            hash_spanned_expr(h, lo);
            hash_spanned_expr(h, hi);
            inclusive.hash(h);
        }
        Expr::Call { callee, type_args, args, trailing } => {
            21u8.hash(h);
            hash_spanned_expr(h, callee);
            type_args.len().hash(h);
            for t in type_args {
                hash_type(h, t);
            }
            args.len().hash(h);
            for a in args {
                hash_call_arg(h, a);
            }
            hash_opt(h, trailing, hash_block);
        }
        Expr::New { target, type_args, args } => {
            22u8.hash(h);
            hash_arc_str(h, target);
            type_args.len().hash(h);
            for t in type_args {
                hash_type(h, t);
            }
            args.len().hash(h);
            for a in args {
                hash_call_arg(h, a);
            }
        }
        Expr::Index { base, index } => {
            23u8.hash(h);
            hash_spanned_expr(h, base);
            hash_spanned_expr(h, index);
        }
        Expr::Member { base, field } => {
            24u8.hash(h);
            hash_spanned_expr(h, base);
            hash_arc_str(h, field);
        }
        Expr::Cast { expr, ty } => {
            25u8.hash(h);
            hash_spanned_expr(h, expr);
            hash_type(h, ty);
        }
        Expr::Is { base, target } => {
            26u8.hash(h);
            hash_spanned_expr(h, base);
            hash_type(h, target);
        }
        Expr::ImplicitMember(parts) => {
            27u8.hash(h);
            parts.len().hash(h);
            for p in parts {
                hash_arc_str(h, p);
            }
        }
        Expr::Macro { name, args, bracket } => {
            28u8.hash(h);
            hash_arc_str(h, name);
            args.len().hash(h);
            for a in args {
                hash_spanned_expr(h, a);
            }
            bracket.hash(h);
        }
        Expr::Closure { decay, is_async, params, ret, throws, body } => {
            29u8.hash(h);
            decay.hash(h);
            is_async.hash(h);
            params.len().hash(h);
            for p in params {
                hash_param(h, p);
            }
            hash_opt(h, ret, |h, t| hash_type(h, t));
            throws.hash(h);
            hash_fn_body(h, body);
        }
        Expr::UnsafeBlock(b) => {
            30u8.hash(h);
            hash_block(h, b);
        }
        Expr::Await(e) => {
            31u8.hash(h);
            hash_spanned_expr(h, e);
        }
        Expr::Propagate(e) => {
            32u8.hash(h);
            hash_spanned_expr(h, e);
        }
        Expr::Tuple(elems) => {
            33u8.hash(h);
            elems.len().hash(h);
            for e in elems {
                hash_spanned_expr(h, e);
            }
        }
        Expr::TupleGet { base, index } => {
            34u8.hash(h);
            hash_spanned_expr(h, base);
            index.hash(h);
        }
        Expr::Switch { scrutinee, cases, default } => {
            35u8.hash(h);
            hash_spanned_expr(h, scrutinee);
            cases.len().hash(h);
            for c in cases {
                hash_switch_expr_case(h, c);
            }
            hash_opt(h, default, |h, b| match b {
                SwitchExprBody::Expr(e) => {
                    0u8.hash(h);
                    hash_spanned_expr(h, e);
                }
                SwitchExprBody::Block(blk) => {
                    1u8.hash(h);
                    hash_block(h, blk);
                }
            });
        }
    }
}

fn entry_fingerprint(entry: &FnEntry) -> u64 {
    let mut h = FnvHasher(0xcbf2_9ce4_8422_2325);
    entry.is_unsafe.hash(&mut h);
    hash_span(&mut h, entry.span);
    match entry.body {
        FnBodyKind::Body(body) => {
            0u8.hash(&mut h);
            hash_fn_body(&mut h, body);
        }
        FnBodyKind::Block(body) => {
            1u8.hash(&mut h);
            hash_block(&mut h, body);
        }
    }
    h.finish()
}

fn dotted_into(expr: &Expr, out: &mut String) -> bool {
    let mark = out.len();
    match expr {
        Expr::Ident(n) => {
            out.push_str(n);
            true
        }
        Expr::This => {
            out.push_str("this");
            true
        }
        Expr::Super => {
            out.push_str("super");
            true
        }
        Expr::Member { base, field } => {
            if !dotted_into(&base.node, out) {
                out.truncate(mark);
                return false;
            }
            out.push('.');
            out.push_str(field);
            true
        }
        _ => {
            out.truncate(mark);
            false
        }
    }
}

thread_local! {
    static DOTTED_POOL: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

fn take_dotted() -> String {
    DOTTED_POOL.with(|pool| pool.borrow_mut().pop()).unwrap_or_default()
}

fn put_dotted(buf: String) {
    let _ = DOTTED_POOL.try_with(|pool| {
        if let Ok(mut pool) = pool.try_borrow_mut() {
            pool.push(buf);
        }
    });
}

fn is_pointer_base(expr: &Expr) -> bool {
    match expr {
        Expr::Ident(n) => &**n == "Pointer" || &**n == "Address",
        Expr::Member { base, .. } => is_pointer_base(&base.node),
        _ => false,
    }
}

fn is_pointer_callee(expr: &Expr) -> bool {
    match expr {
        Expr::Ident(n) => &**n == "Pointer" || &**n == "Address",
        Expr::Member { base, .. } => is_pointer_base(&base.node),
        _ => false,
    }
}

impl Facts<'_> {
    fn resolve_loose(&self, name: &str) -> Option<String> {
        if self.fns.contains_key(name) {
            return Some(name.to_string());
        }
        if !name.contains('.') {
            return None;
        }
        let tail = name.rsplit('.').next().unwrap_or(name);
        match self.by_tail.get(tail) {
            Some(Some(hit)) => Some(hit.clone()),
            _ => None,
        }
    }
}

fn uses_mut<'b>(
    uses: &'b mut BTreeMap<String, FnUse>,
    owner: &str,
) -> &'b mut FnUse {
    uses.get_mut(owner).expect("use entry registered")
}

fn record_call(
    facts: &Facts,
    uses: &mut BTreeMap<String, FnUse>,
    owner: &str,
    depth: &[usize],
    name: &str,
    span: Span,
) {
    let target = facts.resolve_loose(name);
    let exact = facts.fns.contains_key(name).then(|| name.to_string());
    let is_native = target
        .as_ref()
        .is_some_and(|t| facts.native.contains(t))
        || facts.native.contains(name);
    let is_unsafe_target = target
        .as_ref()
        .is_some_and(|t| facts.unsafe_fns.contains(t));
    {
        let u = uses_mut(uses, owner);
        if is_native {
            u.ffi += 1;
        }
        if is_unsafe_target {
            u.unsafe_calls += 1;
        }
        match &target {
            Some(t) => {
                if !u.calls.contains(t.as_str()) {
                    u.calls.insert(t.clone());
                }
            }
            None => {
                u.calls.insert(format!("~{name}"));
            }
        }
    }
    if let Some(&i) = depth.last() {
        let u = uses_mut(uses, owner);
        let b = &mut u.blocks[i];
        if is_native {
            b.ffi += 1;
        }
        if is_unsafe_target {
            b.unsafe_calls += 1;
        }
        match &exact {
            Some(t) => {
                if !b.calls.contains(t.as_str()) {
                    b.calls.insert(t.clone());
                }
            }
            None => {
                b.unknown = true;
            }
        }
    }
    if is_native && depth.is_empty() && !uses[owner].in_unsafe_fn {
        uses_mut(uses, owner)
            .uncovered_ffi
            .push((name.to_string(), span));
    }
}

fn record_raw(uses: &mut BTreeMap<String, FnUse>, owner: &str, depth: &[usize]) {
    let u = uses_mut(uses, owner);
    u.raw += 1;
    if let Some(&i) = depth.last() {
        u.blocks[i].raw += 1;
    }
}

fn record_arith(uses: &mut BTreeMap<String, FnUse>, owner: &str, depth: &[usize]) {
    let u = uses_mut(uses, owner);
    u.arith = true;
    if let Some(&i) = depth.last() {
        u.blocks[i].arith = true;
    }
}

fn walk_body(
    facts: &Facts,
    uses: &mut BTreeMap<String, FnUse>,
    owner: &str,
    body: &FnBody,
    depth: &mut Vec<usize>,
) {
    match body {
        FnBody::Block(b) => walk_block(facts, uses, owner, b, depth),
        FnBody::Expr(e) => walk_expr(facts, uses, owner, e, depth),
    }
}

fn walk_block(
    facts: &Facts,
    uses: &mut BTreeMap<String, FnUse>,
    owner: &str,
    block: &Block,
    depth: &mut Vec<usize>,
) {
    for stmt in &block.stmts {
        walk_stmt(facts, uses, owner, stmt, depth);
    }
}

fn walk_stmt(
    facts: &Facts,
    uses: &mut BTreeMap<String, FnUse>,
    owner: &str,
    stmt: &Spanned<Stmt>,
    depth: &mut Vec<usize>,
) {
    match &stmt.node {
        Stmt::Var { value, .. } => walk_expr(facts, uses, owner, value, depth),
        Stmt::DestructureTuple { value, .. }
        | Stmt::DestructureRecord { value, .. }
        | Stmt::DestructureArray { value, .. } => {
            walk_expr(facts, uses, owner, value, depth);
        }
        Stmt::Assign { target, value, op } => {
            walk_expr(facts, uses, owner, target, depth);
            walk_expr(facts, uses, owner, value, depth);
            if *op != AssignOp::Eq {
                record_arith(uses, owner, depth);
            }
        }
        Stmt::Expr(e) => walk_expr(facts, uses, owner, e, depth),
        Stmt::If { cond, then, otherwise } => {
            match cond {
                IfCond::Expr(e) | IfCond::Let { value: e, .. } => {
                    walk_expr(facts, uses, owner, e, depth);
                }
            }
            walk_block(facts, uses, owner, then, depth);
            if let Some(e) = otherwise {
                match e {
                    Else::Block(b) => walk_block(facts, uses, owner, b, depth),
                    Else::If(s) => walk_stmt(facts, uses, owner, s, depth),
                }
            }
        }
        Stmt::For { iter, body, .. } => {
            walk_expr(facts, uses, owner, iter, depth);
            walk_block(facts, uses, owner, body, depth);
        }
        Stmt::While { cond, body } | Stmt::DoWhile { cond, body } => {
            walk_expr(facts, uses, owner, cond, depth);
            walk_block(facts, uses, owner, body, depth);
        }
        Stmt::Switch { scrutinee, cases, default } => {
            walk_expr(facts, uses, owner, scrutinee, depth);
            for c in cases {
                if let Some(g) = &c.guard {
                    walk_expr(facts, uses, owner, g, depth);
                }
                for s in &c.body {
                    walk_stmt(facts, uses, owner, s, depth);
                }
            }
            if let Some(d) = default {
                for s in d {
                    walk_stmt(facts, uses, owner, s, depth);
                }
            }
        }
        Stmt::Return(e) => {
            if let Some(e) = e {
                walk_expr(facts, uses, owner, e, depth);
            }
        }
        Stmt::Assert(e) => walk_expr(facts, uses, owner, e, depth),
        Stmt::Defer(b) => walk_block(facts, uses, owner, b, depth),
        Stmt::Guard { value, otherwise, .. } => {
            walk_expr(facts, uses, owner, value, depth);
            walk_block(facts, uses, owner, otherwise, depth);
        }
        Stmt::Try { body, catch, finally } => {
            walk_block(facts, uses, owner, body, depth);
            if let Some((_, b)) = catch {
                walk_block(facts, uses, owner, b, depth);
            }
            if let Some(b) = finally {
                walk_block(facts, uses, owner, b, depth);
            }
        }
        Stmt::Throw(e) => {
            if let Some(e) = e {
                walk_expr(facts, uses, owner, e, depth);
            }
        }
        Stmt::ArenaBlock { arena, body } => {
            walk_expr(facts, uses, owner, arena, depth);
            walk_block(facts, uses, owner, body, depth);
        }
        Stmt::UnsafeBlock(b) => {
            push_block(uses, owner, stmt.span);
            let idx = uses[owner].blocks.len() - 1;
            depth.push(idx);
            walk_block(facts, uses, owner, b, depth);
            depth.pop();
        }
        Stmt::Slot { body, .. } => walk_block(facts, uses, owner, body, depth),
        Stmt::Spread { value, .. } => walk_expr(facts, uses, owner, value, depth),
        Stmt::Break | Stmt::Continue | Stmt::Fallthrough | Stmt::Pass | Stmt::Empty => {}
    }
}

fn push_block(uses: &mut BTreeMap<String, FnUse>, owner: &str, span: Span) {
    uses_mut(uses, owner).blocks.push(BlockUse {
        span,
        ffi: 0,
        raw: 0,
        unsafe_calls: 0,
        arith: false,
        unknown: false,
        calls: BTreeSet::new(),
    });
}

fn walk_expr(
    facts: &Facts,
    uses: &mut BTreeMap<String, FnUse>,
    owner: &str,
    expr: &Spanned<Expr>,
    depth: &mut Vec<usize>,
) {
    match &expr.node {
        Expr::RegexLit { .. } => {}
        Expr::Markup(m) => {
            if let Some(callee) = &m.callee {
                walk_expr(facts, uses, owner, callee, depth);
            }
            for attr in &m.attrs {
                if let Some(v) = &attr.value {
                    walk_expr(facts, uses, owner, v, depth);
                }
            }
            for child in &m.children {
                match child {
                    MarkupChild::Expr(x) | MarkupChild::Element(x) => {
                        walk_expr(facts, uses, owner, x, depth)
                    }
                    MarkupChild::Text { .. } => {}
                }
            }
        }
        Expr::Ident(n) if &**n == "Pointer" || &**n == "Address" => {
            record_raw(uses, owner, depth);
        }
        Expr::Member { base, .. } if is_pointer_base(&base.node) => {
            record_raw(uses, owner, depth);
            walk_expr(facts, uses, owner, base, depth);
        }
        Expr::Call { callee, args, trailing, .. } => {
            if is_pointer_callee(&callee.node) {
                record_raw(uses, owner, depth);
            }
            let mut name = take_dotted();
            name.clear();
            if dotted_into(&callee.node, &mut name) {
                record_call(facts, uses, owner, depth, &name, expr.span);
            }
            put_dotted(name);
            walk_expr(facts, uses, owner, callee, depth);
            for a in args {
                walk_call_arg(facts, uses, owner, a, depth);
            }
            if let Some(b) = trailing {
                walk_block(facts, uses, owner, b, depth);
            }
        }
        Expr::New { args, .. } => {
            for a in args {
                walk_call_arg(facts, uses, owner, a, depth);
            }
        }
        Expr::OptCall { base, args, field } => {
            let _ = field;
            walk_expr(facts, uses, owner, base, depth);
            for a in args {
                walk_call_arg(facts, uses, owner, a, depth);
            }
        }
        Expr::Unary { op, rhs } => {
            if matches!(op, UnOp::AddrOf | UnOp::Deref) {
                record_raw(uses, owner, depth);
            }
            walk_expr(facts, uses, owner, rhs, depth);
        }
        Expr::Postfix { expr: inner, .. } => {
            record_arith(uses, owner, depth);
            walk_expr(facts, uses, owner, inner, depth);
        }
        Expr::Binary { op, lhs, rhs } => {
            if matches!(op, BinOp::Add | BinOp::Sub) {
                record_arith(uses, owner, depth);
            }
            walk_expr(facts, uses, owner, lhs, depth);
            walk_expr(facts, uses, owner, rhs, depth);
        }
        Expr::Interp(parts) => {
            for p in parts {
                if let InterpPart::Expr(e) = p {
                    walk_expr(facts, uses, owner, e, depth);
                }
            }
        }
        Expr::Bytes(_) => {}
        Expr::Array(elems) => {
            for e in elems {
                walk_expr(facts, uses, owner, &e.expr, depth);
            }
        }
        Expr::Record(fields) => {
            for e in fields {
                walk_expr(facts, uses, owner, e.value(), depth);
            }
        }
        Expr::MapLiteral(entries) => {
            for e in entries {
                walk_expr(facts, uses, owner, e.value(), depth);
            }
        }
        Expr::Ternary { cond, then, otherwise } => {
            walk_expr(facts, uses, owner, cond, depth);
            walk_expr(facts, uses, owner, then, depth);
            walk_expr(facts, uses, owner, otherwise, depth);
        }
        Expr::Coalesce { lhs, rhs } => {
            walk_expr(facts, uses, owner, lhs, depth);
            walk_expr(facts, uses, owner, rhs, depth);
        }
        Expr::OptChain { base, .. } => walk_expr(facts, uses, owner, base, depth),
        Expr::Range { lo, hi, .. } => {
            walk_expr(facts, uses, owner, lo, depth);
            walk_expr(facts, uses, owner, hi, depth);
        }
        Expr::Index { base, index } => {
            walk_expr(facts, uses, owner, base, depth);
            walk_expr(facts, uses, owner, index, depth);
        }
        Expr::Cast { expr: inner, .. } | Expr::Is { base: inner, .. } => {
            walk_expr(facts, uses, owner, inner, depth);
        }
        Expr::Macro { args, .. } => {
            for a in args {
                walk_expr(facts, uses, owner, a, depth);
            }
        }
        Expr::Closure { body, .. } => match body {
            FnBody::Block(b) => walk_block(facts, uses, owner, b, depth),
            FnBody::Expr(e) => walk_expr(facts, uses, owner, e, depth),
        },
        Expr::UnsafeBlock(b) => {
            push_block(uses, owner, expr.span);
            let idx = uses[owner].blocks.len() - 1;
            depth.push(idx);
            walk_block(facts, uses, owner, b, depth);
            depth.pop();
        }
        Expr::Await(inner) | Expr::Propagate(inner) => {
            walk_expr(facts, uses, owner, inner, depth);
        }
        Expr::Tuple(elems) => {
            for e in elems {
                walk_expr(facts, uses, owner, e, depth);
            }
        }
        Expr::TupleGet { base, .. } => walk_expr(facts, uses, owner, base, depth),
        Expr::Switch { scrutinee, cases, default } => {
            walk_expr(facts, uses, owner, scrutinee, depth);
            for c in cases {
                if let Some(g) = &c.guard {
                    walk_expr(facts, uses, owner, g, depth);
                }
                match &c.body {
                    SwitchExprBody::Expr(e) => walk_expr(facts, uses, owner, e, depth),
                    SwitchExprBody::Block(b) => walk_block(facts, uses, owner, b, depth),
                }
            }
            if let Some(d) = default {
                match d {
                    SwitchExprBody::Expr(e) => walk_expr(facts, uses, owner, e, depth),
                    SwitchExprBody::Block(b) => walk_block(facts, uses, owner, b, depth),
                }
            }
        }
        Expr::Member { base, .. } => walk_expr(facts, uses, owner, base, depth),
        Expr::Ident(_)
        | Expr::This
        | Expr::Super
        | Expr::Bool(_)
        | Expr::Null
        | Expr::Int(_)
        | Expr::UInt(_)
        | Expr::Float(_)
        | Expr::ImplicitMember(_) => {}
    }
}

fn walk_call_arg(
    facts: &Facts,
    uses: &mut BTreeMap<String, FnUse>,
    owner: &str,
    arg: &CallArg,
    depth: &mut Vec<usize>,
) {
    walk_expr(facts, uses, owner, &arg.value, depth);
}

fn collect(module: &Module) -> Facts<'_> {
    let mut facts = Facts {
        fns: BTreeMap::new(),
        native: BTreeSet::new(),
        unsafe_fns: BTreeSet::new(),
        by_tail: BTreeMap::new(),
    };
    for decl in module.decls.iter() {
        match &decl.node {
            Decl::Fn(f) => {
                if f.is_unsafe {
                    facts.unsafe_fns.insert(f.name.to_string());
                }
                insert_fn(&mut facts, f.name.to_string(),
                    FnEntry { span: decl.span, is_unsafe: f.is_unsafe, body: FnBodyKind::Body(&f.body) },
                );
            }
            Decl::Class { name, members, .. } => {
                for m in members {
                    match &m.node {
                        ClassMember::Method(f) => {
                            let full = format!("{name}.{}", f.name);
                            if f.is_unsafe {
                                facts.unsafe_fns.insert(full.clone());
                            }
                            insert_fn(&mut facts, 
                                full,
                                FnEntry { span: m.span, is_unsafe: f.is_unsafe, body: FnBodyKind::Body(&f.body) },
                            );
                        }
                        ClassMember::Init { body, .. } => {
                            insert_fn(&mut facts, 
                                format!("{name}.init"),
                                FnEntry { span: m.span, is_unsafe: false, body: FnBodyKind::Block(body) },
                            );
                        }
                        ClassMember::Deinit(b) => {
                            insert_fn(&mut facts, 
                                format!("{name}.deinit"),
                                FnEntry { span: m.span, is_unsafe: false, body: FnBodyKind::Block(b) },
                            );
                        }
                        ClassMember::OnReload { body, .. } => {
                            insert_fn(&mut facts, 
                                format!("{name}.onReload"),
                                FnEntry { span: m.span, is_unsafe: false, body: FnBodyKind::Block(body) },
                            );
                        }
                        _ => {}
                    }
                }
            }
            Decl::Extension { target, members, .. } => {
                let owner = target.path.last().cloned().unwrap_or_default();
                for m in members {
                    if let ClassMember::Method(f) = &m.node {
                        let full = format!("{owner}.{}", f.name);
                        if f.is_unsafe {
                            facts.unsafe_fns.insert(full.clone());
                        }
                        insert_fn(&mut facts, 
                            full,
                            FnEntry { span: m.span, is_unsafe: f.is_unsafe, body: FnBodyKind::Body(&f.body) },
                        );
                    }
                }
            }
            Decl::Import(d) => {
                if matches!(d.source, ImportSource::Native(_)) {
                    for local in native_import_locals(&d.clause) {
                        facts.native.insert(local);
                    }
                }
            }
            Decl::ExportFrom(d) => {
                if matches!(d.source, ImportSource::Native(_)) {
                    if let crate::ast::ExportClause::Native(sigs) = &d.clause {
                        for sig in sigs {
                            let local = sig.alias.as_ref().map(|a| a.to_string()).unwrap_or_else(|| sig.name.to_string());
                            facts.native.insert(local);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    facts
}

fn walk_all(
    facts: &Facts,
    uses: &mut BTreeMap<String, FnUse>,
    module: &Module,
    mut cache: Option<&mut TaintCache>,
    changed: Option<&BTreeSet<String>>,
) {
    let reusable = |cache: &TaintCache, name: &str, span: Span, fingerprint: u64| -> bool {
        changed.is_some_and(|changed| !changed.contains(name))
            && cache
                .uses
                .get(name)
                .is_some_and(|used| used.span == span && used.fingerprint == fingerprint)
    };
    let mut fingerprints: BTreeMap<String, u64> = BTreeMap::new();
    if cache.is_some() && changed.is_some() {
        for (name, entry) in &facts.fns {
            fingerprints.insert(name.clone(), entry_fingerprint(entry));
        }
    }
    for (name, entry) in &facts.fns {
        let fingerprint = fingerprints.get(name).copied().unwrap_or(0);
        if let Some(cache) = cache.as_deref_mut()
            && reusable(cache, name, entry.span, fingerprint)
            && let Some(cached) = cache.uses.get(name)
        {
            uses.insert(name.clone(), cached.clone());
            continue;
        }
        uses.insert(
            name.clone(),
            FnUse::blank(entry.span, fingerprint, entry.is_unsafe),
        );
    }
    for (name, entry) in &facts.fns {
        let fingerprint = fingerprints.get(name).copied().unwrap_or(0);
        if let Some(cache) = cache.as_deref_mut()
            && reusable(cache, name, entry.span, fingerprint)
        {
            continue;
        }
        let mut depth = Vec::new();
        match entry.body {
            FnBodyKind::Body(b) => walk_body(facts, uses, name, b, &mut depth),
            FnBodyKind::Block(b) => walk_block(facts, uses, name, b, &mut depth),
        }
        if let Some(cache) = cache.as_deref_mut()
            && fingerprints.contains_key(name)
            && let Some(entry) = uses.get(name)
        {
            cache.uses.insert(name.clone(), entry.clone());
        }
    }
    for decl in module.decls.iter() {
        match &decl.node {
            Decl::Const { value, .. } => {
                uses.insert("<const>".to_string(), FnUse::blank(decl.span, 0, false));
                let mut depth = Vec::new();
                walk_expr(facts, uses, "<const>", value, &mut depth);
            }
            Decl::Stmt(s) => {
                uses.insert("<top-level>".to_string(), FnUse::blank(decl.span, 0, false));
                let mut depth = Vec::new();
                walk_stmt(facts, uses, "<top-level>", s, &mut depth);
            }
            _ => {}
        }
    }
}

fn tainted_set(facts: &Facts, uses: &BTreeMap<String, FnUse>) -> BTreeMap<String, bool> {
    let mut tainted: BTreeMap<String, bool> = BTreeMap::new();
    for name in facts.fns.keys() {
        tainted.insert(name.clone(), uses[name].direct_seeds() > 0);
    }
    let mut callers: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for name in facts.fns.keys() {
        for callee in &uses[name].calls {
            callers.entry(callee.clone()).or_default().push(name.clone());
        }
    }
    let mut queue: VecDeque<String> = tainted
        .iter()
        .filter(|(_, t)| **t)
        .map(|(n, _)| n.clone())
        .collect();
    while let Some(cur) = queue.pop_front() {
        let Some(parents) = callers.get(&cur) else {
            continue;
        };
        for parent in parents {
            if let Some(slot) = tainted.get_mut(parent)
                && !*slot
            {
                *slot = true;
                queue.push_back(parent.clone());
            }
        }
    }
    tainted
}

fn lint_blocks(
    facts: &Facts,
    uses: &BTreeMap<String, FnUse>,
    owner: &str,
    tainted: &BTreeMap<String, bool>,
    diags: &mut Vec<Diagnostic>,
) {
    let Some(u) = uses.get(owner) else {
        return;
    };
    for b in &u.blocks {
        if b.span == (Span { start: 0, end: 0 }) {
            continue;
        }
        if block_lintable(facts, b, tainted) {
            diags.push(
                Diagnostic::new(Code::W202, "unneeded `unsafe` block".to_string())
                    .with_span(b.span)
                    .with_hint("remove the `unsafe` block or move a foreign call into it"),
            );
        }
    }
}

fn block_lintable(
    facts: &Facts,
    block: &BlockUse,
    tainted: &BTreeMap<String, bool>,
) -> bool {
    if block.ffi > 0 || block.raw > 0 || block.unsafe_calls > 0 || block.arith || block.unknown {
        return false;
    }
    for c in &block.calls {
        if !facts.fns.contains_key(c) {
            return false;
        }
        if tainted.get(c).copied().unwrap_or(true) {
            return false;
        }
    }
    true
}

pub fn check_module(module: &Module) -> Vec<Diagnostic> {
    check_inner(module, None, None)
}

pub fn check_module_cached(
    module: &Module,
    cache: &mut TaintCache,
    changed: Option<&BTreeSet<String>>,
) -> Vec<Diagnostic> {
    check_inner(module, Some(cache), changed)
}

fn check_inner(
    module: &Module,
    mut cache: Option<&mut TaintCache>,
    changed: Option<&BTreeSet<String>>,
) -> Vec<Diagnostic> {
    let facts = collect(module);
    let mut uses: BTreeMap<String, FnUse> = BTreeMap::new();
    walk_all(&facts, &mut uses, module, cache.as_deref_mut(), changed);
    let tainted = tainted_set(&facts, &uses);
    let mut diags = Vec::new();
    let mut owners: Vec<String> = facts.fns.keys().cloned().collect();
    if uses.contains_key("<const>") {
        owners.push("<const>".to_string());
    }
    if uses.contains_key("<top-level>") {
        owners.push("<top-level>".to_string());
    }
    for owner in &owners {
        let Some(u) = uses.get(owner) else {
            continue;
        };
        for (callee, span) in &u.uncovered_ffi {
            diags.push(
                Diagnostic::new(
                    Code::E201,
                    format!("foreign call to `{callee}` needs `unsafe`"),
                )
                .with_span(*span)
                .with_hint("wrap the call in `unsafe { ... }`"),
            );
        }
        lint_blocks(&facts, &uses, owner, &tainted, &mut diags);
    }
    diags.sort_by(|a, b| {
        a.code
            .as_str()
            .cmp(b.code.as_str())
            .then(a.message.cmp(&b.message))
    });
    diags
}

pub fn boundary_map(module: &Module) -> Vec<Boundary> {
    let facts = collect(module);
    let mut uses: BTreeMap<String, FnUse> = BTreeMap::new();
    walk_all(&facts, &mut uses, module, None, None);
    let tainted = tainted_set(&facts, &uses);
    let mut out = Vec::new();
    for name in facts.fns.keys() {
        if !tainted[name] {
            continue;
        }
        let u = &uses[name];
        out.push(Boundary {
            name: name.clone(),
            span: u.span,
            direct_seeds: u.direct_seeds(),
            contained: u.uncovered_ffi.is_empty(),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::Parser;

    fn parse(src: &str) -> Module {
        Parser::parse_module(src).unwrap_or_else(|e| panic!("{e}"))
    }

    fn codes(module: &Module) -> Vec<String> {
        check_module(module)
            .iter()
            .map(|d| format!("{}:{}", d.code.as_str(), d.message))
            .collect()
    }

    #[test]
    fn cache_reanalyzes_changed_functions() {
        let old = parse(
            "import { fn f(): Int } from native \"z\"\nfn A(): Int { return 0; }\nfn Main(): Int { return A(); }",
        );
        let mut cache = TaintCache::new();
        let first = check_module_cached(&old, &mut cache, None);
        assert!(first.iter().all(|d| d.code != Code::E201), "{first:?}");

        let new = parse(
            "import { fn f(): Int } from native \"z\"\nfn A(): Int { return f(); }\nfn Main(): Int { return A(); }",
        );
        let changed = BTreeSet::from(["A".to_string()]);
        let second = check_module_cached(&new, &mut cache, Some(&changed));
        assert!(
            second.iter().any(|d| d.code == Code::E201),
            "cache must re-walk changed functions: {second:?}"
        );
    }

    #[test]
    fn cache_reanalyzes_same_span_body_edit_with_empty_changed() {
        let old = parse(
            "import { fn f(): Int } from native \"z\"\nfn g(): Int { return 1; }\nfn A(): Int { return g(); }",
        );
        let new = parse(
            "import { fn f(): Int } from native \"z\"\nfn g(): Int { return 1; }\nfn A(): Int { return f(); }",
        );
        assert_eq!(old.decls[2].span, new.decls[2].span);
        let mut cache = TaintCache::new();
        let empty = BTreeSet::new();
        let first = check_module_cached(&old, &mut cache, Some(&empty));
        assert!(first.iter().all(|d| d.code != Code::E201), "{first:?}");
        let second = check_module_cached(&new, &mut cache, Some(&empty));
        assert!(
            second.iter().any(|d| d.code == Code::E201),
            "cache must re-walk a same-span body edit: {second:?}"
        );
    }

    #[test]
    fn ffi_outside_unsafe_is_e201() {
        let m = parse(
            "import { fn compressBound(sourceLen: Int): Int } from native \"z\"\nfn Main(): Int {\n    return compressBound(100);\n}\n",
        );
        let got = codes(&m);
        assert!(got.iter().any(|d| d.starts_with("E201")), "{got:?}");
    }

    #[test]
    fn contained_wrapper_passes() {
        let m = parse(
            "import { fn compressBound(sourceLen: Int): Int } from native \"z\"\nfn bound(n: Int): Int {\n    unsafe {\n        return compressBound(n);\n    }\n}\nfn Main(): Int {\n    return bound(100);\n}\n",
        );
        let got = codes(&m);
        assert!(got.is_empty(), "{got:?}");
        let map = boundary_map(&m);
        assert_eq!(map.len(), 2, "{map:?}");
        assert!(map.iter().any(|b| b.name == "bound" && b.contained));
        assert!(map.iter().any(|b| b.name == "Main" && b.direct_seeds == 0));
    }

    #[test]
    fn empty_unsafe_block_lints() {
        let m = parse("fn Main(): Int {\n    unsafe {\n        return 1;\n    }\n}\n");
        let got = codes(&m);
        assert!(got.iter().any(|d| d.starts_with("W202")), "{got:?}");
    }

    #[test]
    fn loose_member_call_resolves_unique_tail_only() {
        let unique = parse(
            "import { fn f(): Int } from native \"z\"\nclass Holder {\n    fn go(): Int { return f(); }\n}\nfn Main(): Int { return a.b.go(); }",
        );
        let map = boundary_map(&unique);
        assert!(map.iter().any(|b| b.name == "Holder.go"), "{map:?}");
        assert!(
            map.iter().any(|b| b.name == "Main"),
            "unique tail must taint Main through Holder.go: {map:?}"
        );
        let ambiguous = parse(
            "import { fn f(): Int } from native \"z\"\nclass Holder {\n    fn go(): Int { return f(); }\n}\nclass Other {\n    fn go(): Int { return 1; }\n}\nfn Main(): Int { return a.b.go(); }",
        );
        let map = boundary_map(&ambiguous);
        assert!(map.iter().any(|b| b.name == "Holder.go"), "{map:?}");
        assert!(
            !map.iter().any(|b| b.name == "Main"),
            "ambiguous tail must not resolve: {map:?}"
        );
    }

    #[test]
    fn cache_detects_same_span_nested_body_edit() {
        let old = parse(
            "import { fn f(): Int } from native \"z\"\nfn g(): Int { return 1; }\nfn A(): Int { let x = 1 > 0 ? g() : 0; return x; }\nfn Main(): Int { return A(); }",
        );
        let new = parse(
            "import { fn f(): Int } from native \"z\"\nfn g(): Int { return 1; }\nfn A(): Int { let x = 1 > 0 ? f() : 0; return x; }\nfn Main(): Int { return A(); }",
        );
        assert_eq!(old.decls[2].span, new.decls[2].span);
        let mut cache = TaintCache::new();
        let empty = BTreeSet::new();
        let first = check_module_cached(&old, &mut cache, Some(&empty));
        assert!(first.iter().all(|d| d.code != Code::E201), "{first:?}");
        let again = check_module_cached(&old, &mut cache, Some(&empty));
        assert!(again.iter().all(|d| d.code != Code::E201), "{again:?}");
        let second = check_module_cached(&new, &mut cache, Some(&empty));
        assert!(
            second.iter().any(|d| d.code == Code::E201),
            "structural fingerprint must spot the nested edit: {second:?}"
        );
    }

    #[test]
    fn plain_check_matches_cached_check_without_incremental_set() {
        let m = parse(
            "import { fn f(): Int } from native \"z\"\nfn A(): Int { return f(); }\nfn Main(): Int {\n    unsafe {\n        return 1;\n    }\n}",
        );
        let plain = codes(&m);
        let mut cache = TaintCache::new();
        let cached: Vec<String> = check_module_cached(&m, &mut cache, None)
            .iter()
            .map(|d| format!("{}:{}", d.code.as_str(), d.message))
            .collect();
        assert_eq!(plain, cached);
        assert!(plain.iter().any(|d| d.starts_with("E201")), "{plain:?}");
        assert!(plain.iter().any(|d| d.starts_with("W202")), "{plain:?}");
    }
}

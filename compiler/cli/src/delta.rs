use diagnostics::{decl_file, DeclFiles};
use frontend::ast as A;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::collections::BTreeMap;

pub enum Delta {
    Pure { swapped: Vec<String> },
    Structural { name: String },
}

type FnSigKey = (Vec<Option<A::Type>>, Option<A::Type>, bool);

fn fn_sig_key(f: &A::FnDecl) -> FnSigKey {
    let params = f.params.iter().map(|p| p.ty.clone()).collect();
    (params, f.ret.clone(), f.throws)
}

#[derive(PartialEq)]
struct TypeShape {
    fields: Vec<(String, Option<A::Type>)>,
    methods: Vec<(String, FnSigKey)>,
    variants: Vec<(String, Vec<A::Type>)>,
}

fn member_shapes(members: &[A::Spanned<A::ClassMember>]) -> (Vec<(String, Option<A::Type>)>, Vec<(String, FnSigKey)>) {
    let mut fields = Vec::new();
    let mut methods = Vec::new();
    for m in members {
        match &m.node {
            A::ClassMember::Field(f) => fields.push((f.name.to_string(), f.ty.clone())),
            A::ClassMember::Method(f) => methods.push((f.name.to_string(), fn_sig_key(f))),
            A::ClassMember::Init { params, .. } => {
                methods.push(("init".to_string(), (params.iter().map(|p| p.ty.clone()).collect(), None, false)));
            }
            A::ClassMember::Deinit(_) => methods.push(("deinit".to_string(), (Vec::new(), None, false))),
            A::ClassMember::OnReload { params, .. } => {
                methods.push(("onReload".to_string(), (params.iter().map(|p| p.ty.clone()).collect(), None, false)));
            }
        }
    }
    (fields, methods)
}

struct Tables<'a> {
    fns: BTreeMap<String, &'a A::FnDecl>,
    types: BTreeMap<String, TypeShape>,
    consts: BTreeMap<String, Option<A::Type>>,
    bodies: BTreeMap<String, u64>,
}

struct BodyHasher(u64);

impl BodyHasher {
    fn new() -> Self {
        BodyHasher(0xcbf2_9ce4_8422_2325)
    }

    fn byte(&mut self, b: u8) {
        self.0 ^= u64::from(b);
        self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
    }

    fn tag(&mut self, t: u8) {
        self.byte(t);
    }

    fn u64v(&mut self, v: u64) {
        for b in v.to_le_bytes() {
            self.byte(b);
        }
    }

    fn i64v(&mut self, v: i64) {
        self.u64v(v as u64);
    }

    fn usizev(&mut self, v: usize) {
        self.u64v(v as u64);
    }

    fn boolv(&mut self, v: bool) {
        self.byte(u8::from(v));
    }

    fn text(&mut self, s: &str) {
        self.usizev(s.len());
        for &b in s.as_bytes() {
            self.byte(b);
        }
    }

    fn opt_text(&mut self, s: &Option<std::sync::Arc<str>>) {
        match s {
            Some(s) => {
                self.boolv(true);
                self.text(s);
            }
            None => self.boolv(false),
        }
    }
}

fn hash_type(h: &mut BodyHasher, ty: &A::Type) {
    h.tag(1);
    h.usizev(ty.path.len());
    for p in &ty.path {
        h.text(p);
    }
    h.usizev(ty.args.len());
    for a in &ty.args {
        hash_type(h, a);
    }
    h.boolv(ty.nullable);
    match &ty.fn_sig {
        Some(sig) => {
            h.boolv(true);
            h.usizev(sig.params.len());
            for p in &sig.params {
                hash_type(h, p);
            }
            match &sig.ret {
                Some(r) => {
                    h.boolv(true);
                    hash_type(h, r);
                }
                None => h.boolv(false),
            }
        }
        None => h.boolv(false),
    }
    h.usizev(ty.tuple.len());
    for t in &ty.tuple {
        hash_type(h, t);
    }
    h.usizev(ty.union.len());
    for t in &ty.union {
        hash_type(h, t);
    }
}

fn hash_opt_type(h: &mut BodyHasher, ty: &Option<A::Type>) {
    match ty {
        Some(t) => {
            h.boolv(true);
            hash_type(h, t);
        }
        None => h.boolv(false),
    }
}

fn hash_param(h: &mut BodyHasher, p: &A::Param) {
    h.text(&p.name);
    hash_opt_type(h, &p.ty);
    match &p.default {
        Some(e) => {
            h.boolv(true);
            hash_expr(h, &e.node);
        }
        None => h.boolv(false),
    }
    h.boolv(p.promote);
    h.boolv(p.by_ref);
    h.boolv(p.by_mut);
}

fn hash_pattern(h: &mut BodyHasher, pat: &A::Pattern) {
    match pat {
        A::Pattern::Literal(e) => {
            h.tag(1);
            hash_expr(h, &e.node);
        }
        A::Pattern::Range { lo, hi, inclusive } => {
            h.tag(2);
            hash_expr(h, &lo.node);
            hash_expr(h, &hi.node);
            h.boolv(*inclusive);
        }
        A::Pattern::Is(ty) => {
            h.tag(3);
            hash_type(h, ty);
        }
        A::Pattern::Enum { path, args } => {
            h.tag(4);
            h.usizev(path.len());
            for p in path {
                h.text(p);
            }
            h.usizev(args.len());
            for a in args {
                hash_pattern(h, a);
            }
        }
        A::Pattern::Wildcard => h.tag(5),
    }
}

fn hash_block(h: &mut BodyHasher, block: &A::Block) {
    h.usizev(block.stmts.len());
    for s in &block.stmts {
        hash_stmt(h, &s.node);
    }
}

fn hash_fn_body(h: &mut BodyHasher, body: &A::FnBody) {
    match body {
        A::FnBody::Block(b) => {
            h.tag(1);
            hash_block(h, b);
        }
        A::FnBody::Expr(e) => {
            h.tag(2);
            hash_expr(h, &e.node);
        }
    }
}

fn hash_if_cond(h: &mut BodyHasher, cond: &A::IfCond) {
    match cond {
        A::IfCond::Expr(e) => {
            h.tag(1);
            hash_expr(h, &e.node);
        }
        A::IfCond::Let { name, value } => {
            h.tag(2);
            h.text(name);
            hash_expr(h, &value.node);
        }
    }
}

fn hash_else(h: &mut BodyHasher, els: &A::Else) {
    match els {
        A::Else::Block(b) => {
            h.tag(1);
            hash_block(h, b);
        }
        A::Else::If(s) => {
            h.tag(2);
            hash_stmt(h, &s.node);
        }
    }
}

fn hash_stmt(h: &mut BodyHasher, stmt: &A::Stmt) {
    match stmt {
        A::Stmt::Var { mutable, is_static, is_threadlocal, name, ty, value } => {
            h.tag(1);
            h.boolv(*mutable);
            h.boolv(*is_static);
            h.boolv(*is_threadlocal);
            h.text(name);
            hash_opt_type(h, ty);
            hash_expr(h, &value.node);
        }
        A::Stmt::DestructureTuple { names, ty, value } => {
            h.tag(2);
            h.usizev(names.len());
            for n in names {
                h.text(n);
            }
            hash_opt_type(h, ty);
            hash_expr(h, &value.node);
        }
        A::Stmt::DestructureRecord { fields, rest, value } => {
            h.tag(3);
            h.usizev(fields.len());
            for (a, b) in fields {
                h.text(a);
                h.text(b);
            }
            h.opt_text(rest);
            hash_expr(h, &value.node);
        }
        A::Stmt::DestructureArray { names, rest, value } => {
            h.tag(4);
            h.usizev(names.len());
            for n in names {
                h.text(n);
            }
            h.opt_text(rest);
            hash_expr(h, &value.node);
        }
        A::Stmt::Assign { target, op, value } => {
            h.tag(5);
            hash_expr(h, &target.node);
            h.u64v(match op {
                A::AssignOp::Eq => 0,
                A::AssignOp::PlusEq => 1,
                A::AssignOp::MinusEq => 2,
                A::AssignOp::StarEq => 3,
                A::AssignOp::SlashEq => 4,
                A::AssignOp::PercentEq => 5,
                A::AssignOp::ShlEq => 6,
                A::AssignOp::ShrEq => 7,
                A::AssignOp::ZshrEq => 8,
            });
            hash_expr(h, &value.node);
        }
        A::Stmt::Expr(e) => {
            h.tag(6);
            hash_expr(h, &e.node);
        }
        A::Stmt::If { cond, then, otherwise } => {
            h.tag(7);
            hash_if_cond(h, cond);
            hash_block(h, then);
            match otherwise {
                Some(o) => {
                    h.boolv(true);
                    hash_else(h, o);
                }
                None => h.boolv(false),
            }
        }
        A::Stmt::For { binding, iter, body } => {
            h.tag(8);
            match binding {
                A::ForBinding::One(n) => {
                    h.tag(1);
                    h.text(n);
                }
                A::ForBinding::Many(ns) => {
                    h.tag(2);
                    h.usizev(ns.len());
                    for n in ns {
                        h.text(n);
                    }
                }
            }
            hash_expr(h, &iter.node);
            hash_block(h, body);
        }
        A::Stmt::While { cond, body } => {
            h.tag(9);
            hash_expr(h, &cond.node);
            hash_block(h, body);
        }
        A::Stmt::DoWhile { body, cond } => {
            h.tag(10);
            hash_block(h, body);
            hash_expr(h, &cond.node);
        }
        A::Stmt::Switch { scrutinee, cases, default } => {
            h.tag(11);
            hash_expr(h, &scrutinee.node);
            h.usizev(cases.len());
            for c in cases {
                hash_pattern(h, &c.pattern);
                match &c.guard {
                    Some(g) => {
                        h.boolv(true);
                        hash_expr(h, &g.node);
                    }
                    None => h.boolv(false),
                }
                h.usizev(c.body.len());
                for s in &c.body {
                    hash_stmt(h, &s.node);
                }
            }
            match default {
                Some(ds) => {
                    h.boolv(true);
                    h.usizev(ds.len());
                    for s in ds {
                        hash_stmt(h, &s.node);
                    }
                }
                None => h.boolv(false),
            }
        }
        A::Stmt::Return(e) => {
            h.tag(12);
            match e {
                Some(e) => {
                    h.boolv(true);
                    hash_expr(h, &e.node);
                }
                None => h.boolv(false),
            }
        }
        A::Stmt::Break => h.tag(13),
        A::Stmt::Continue => h.tag(14),
        A::Stmt::Fallthrough => h.tag(15),
        A::Stmt::Pass => h.tag(16),
        A::Stmt::Empty => h.tag(17),
        A::Stmt::Assert(e) => {
            h.tag(18);
            hash_expr(h, &e.node);
        }
        A::Stmt::Defer(b) => {
            h.tag(19);
            hash_block(h, b);
        }
        A::Stmt::Guard { name, value, otherwise } => {
            h.tag(20);
            h.text(name);
            hash_expr(h, &value.node);
            hash_block(h, otherwise);
        }
        A::Stmt::Try { body, catch, finally } => {
            h.tag(21);
            hash_block(h, body);
            match catch {
                Some((n, b)) => {
                    h.boolv(true);
                    h.text(n);
                    hash_block(h, b);
                }
                None => h.boolv(false),
            }
            match finally {
                Some(b) => {
                    h.boolv(true);
                    hash_block(h, b);
                }
                None => h.boolv(false),
            }
        }
        A::Stmt::Throw(e) => {
            h.tag(22);
            match e {
                Some(e) => {
                    h.boolv(true);
                    hash_expr(h, &e.node);
                }
                None => h.boolv(false),
            }
        }
        A::Stmt::UnsafeBlock(b) => {
            h.tag(23);
            hash_block(h, b);
        }
        A::Stmt::Slot { name, body } => {
            h.tag(24);
            h.text(name);
            hash_block(h, body);
        }
        A::Stmt::Spread { value } => {
            h.tag(25);
            hash_expr(h, &value.node);
        }
        A::Stmt::ArenaBlock { arena, body } => {
            h.tag(26);
            hash_expr(h, &arena.node);
            hash_block(h, body);
        }
    }
}

fn hash_call_args(h: &mut BodyHasher, args: &[A::CallArg]) {
    h.usizev(args.len());
    for a in args {
        h.opt_text(&a.name);
        hash_expr(h, &a.value.node);
    }
}

fn hash_expr(h: &mut BodyHasher, e: &A::Expr) {
    match e {
        A::Expr::Ident(n) => {
            h.tag(1);
            h.text(n);
        }
        A::Expr::This => h.tag(2),
        A::Expr::Super => h.tag(3),
        A::Expr::Bool(v) => {
            h.tag(4);
            h.boolv(*v);
        }
        A::Expr::Null => h.tag(5),
        A::Expr::Int(v) => {
            h.tag(6);
            h.i64v(*v);
        }
        A::Expr::UInt(v) => {
            h.tag(7);
            h.u64v(*v);
        }
        A::Expr::RegexLit { pattern, flags, .. } => {
            h.tag(37);
            h.text(pattern);
            h.text(flags);
        }
        A::Expr::Markup(m) => {
            h.tag(38);
            match &m.callee {
                Some(c) => {
                    h.tag(1);
                    hash_expr(h, &c.node);
                }
                None => h.tag(0),
            }
            h.usizev(m.type_args.len());
            for t in &m.type_args {
                h.text(&format!("{t:?}"));
            }
            h.boolv(m.self_closing);
            h.usizev(m.attrs.len());
            for attr in &m.attrs {
                h.text(&attr.name);
                match &attr.value {
                    Some(v) => {
                        h.tag(1);
                        hash_expr(h, &v.node);
                    }
                    None => h.tag(0),
                }
            }
            h.usizev(m.children.len());
            for child in &m.children {
                match child {
                    A::MarkupChild::Text { text, .. } => {
                        h.tag(0);
                        h.text(text);
                    }
                    A::MarkupChild::Expr(x) => {
                        h.tag(1);
                        hash_expr(h, &x.node);
                    }
                    A::MarkupChild::Element(x) => {
                        h.tag(2);
                        hash_expr(h, &x.node);
                    }
                }
            }
        }
        A::Expr::Bytes(bs) => {
            h.tag(8);
            h.usizev(bs.len());
            for &b in bs {
                h.byte(b);
            }
        }
        A::Expr::Float(v) => {
            h.tag(9);
            h.u64v(v.to_bits());
        }
        A::Expr::Interp(parts) => {
            h.tag(10);
            h.usizev(parts.len());
            for p in parts {
                match p {
                    A::InterpPart::Text(t) => {
                        h.tag(1);
                        h.text(t);
                    }
                    A::InterpPart::Expr(x) => {
                        h.tag(2);
                        hash_expr(h, &x.node);
                    }
                }
            }
        }
        A::Expr::Array(elems) => {
            h.tag(11);
            h.usizev(elems.len());
            for el in elems {
                h.boolv(el.spread);
                hash_expr(h, &el.expr.node);
            }
        }
        A::Expr::Record(entries) => {
            h.tag(12);
            h.usizev(entries.len());
            for en in entries {
                match en {
                    A::RecordEntry::Field(n, v) => {
                        h.tag(1);
                        h.text(n);
                        hash_expr(h, &v.node);
                    }
                    A::RecordEntry::Spread(v) => {
                        h.tag(2);
                        hash_expr(h, &v.node);
                    }
                }
            }
        }
        A::Expr::MapLiteral(entries) => {
            h.tag(13);
            h.usizev(entries.len());
            for en in entries {
                match en {
                    A::MapEntry::Field(n, v) => {
                        h.tag(1);
                        h.text(n);
                        hash_expr(h, &v.node);
                    }
                    A::MapEntry::Spread(v) => {
                        h.tag(2);
                        hash_expr(h, &v.node);
                    }
                }
            }
        }
        A::Expr::Binary { op, lhs, rhs } => {
            h.tag(14);
            h.u64v(*op as u8 as u64);
            hash_expr(h, &lhs.node);
            hash_expr(h, &rhs.node);
        }
        A::Expr::Unary { op, rhs } => {
            h.tag(15);
            h.u64v(match op {
                A::UnOp::Neg => 0,
                A::UnOp::Not => 1,
                A::UnOp::BitNot => 2,
                A::UnOp::AddrOf => 3,
                A::UnOp::Deref => 4,
                A::UnOp::PreInc => 5,
                A::UnOp::PreDec => 6,
            });
            hash_expr(h, &rhs.node);
        }
        A::Expr::Postfix { op, expr } => {
            h.tag(16);
            h.u64v(*op as u8 as u64);
            hash_expr(h, &expr.node);
        }
        A::Expr::Ternary { cond, then, otherwise } => {
            h.tag(17);
            hash_expr(h, &cond.node);
            hash_expr(h, &then.node);
            hash_expr(h, &otherwise.node);
        }
        A::Expr::Coalesce { lhs, rhs } => {
            h.tag(18);
            hash_expr(h, &lhs.node);
            hash_expr(h, &rhs.node);
        }
        A::Expr::OptChain { base, field } => {
            h.tag(19);
            hash_expr(h, &base.node);
            h.text(field);
        }
        A::Expr::OptCall { base, field, args } => {
            h.tag(20);
            hash_expr(h, &base.node);
            h.text(field);
            hash_call_args(h, args);
        }
        A::Expr::Range { lo, hi, inclusive } => {
            h.tag(21);
            hash_expr(h, &lo.node);
            hash_expr(h, &hi.node);
            h.boolv(*inclusive);
        }
        A::Expr::Call { callee, type_args, args, trailing } => {
            h.tag(22);
            hash_expr(h, &callee.node);
            h.usizev(type_args.len());
            for t in type_args {
                hash_type(h, t);
            }
            hash_call_args(h, args);
            match trailing {
                Some(b) => {
                    h.boolv(true);
                    hash_block(h, b);
                }
                None => h.boolv(false),
            }
        }
        A::Expr::New { target, type_args, args } => {
            h.tag(23);
            h.text(target);
            h.usizev(type_args.len());
            for t in type_args {
                hash_type(h, t);
            }
            hash_call_args(h, args);
        }
        A::Expr::Index { base, index } => {
            h.tag(24);
            hash_expr(h, &base.node);
            hash_expr(h, &index.node);
        }
        A::Expr::Member { base, field } => {
            h.tag(25);
            hash_expr(h, &base.node);
            h.text(field);
        }
        A::Expr::Cast { expr, ty } => {
            h.tag(26);
            hash_expr(h, &expr.node);
            hash_type(h, ty);
        }
        A::Expr::Is { base, target } => {
            h.tag(27);
            hash_expr(h, &base.node);
            hash_type(h, target);
        }
        A::Expr::ImplicitMember(path) => {
            h.tag(28);
            h.usizev(path.len());
            for p in path {
                h.text(p);
            }
        }
        A::Expr::Macro { name, args, bracket } => {
            h.tag(29);
            h.text(name);
            h.usizev(args.len());
            for a in args {
                hash_expr(h, &a.node);
            }
            h.boolv(*bracket);
        }
        A::Expr::Closure { decay, is_async, params, ret, throws, body } => {
            h.tag(30);
            h.boolv(*decay);
            h.boolv(*is_async);
            h.usizev(params.len());
            for p in params {
                hash_param(h, p);
            }
            match ret {
                Some(t) => {
                    h.boolv(true);
                    hash_type(h, t);
                }
                None => h.boolv(false),
            }
            h.boolv(*throws);
            hash_fn_body(h, body);
        }
        A::Expr::UnsafeBlock(b) => {
            h.tag(31);
            hash_block(h, b);
        }
        A::Expr::Await(inner) => {
            h.tag(32);
            hash_expr(h, &inner.node);
        }
        A::Expr::Propagate(inner) => {
            h.tag(33);
            hash_expr(h, &inner.node);
        }
        A::Expr::Tuple(elems) => {
            h.tag(34);
            h.usizev(elems.len());
            for el in elems {
                hash_expr(h, &el.node);
            }
        }
        A::Expr::TupleGet { base, index } => {
            h.tag(35);
            hash_expr(h, &base.node);
            h.usizev(*index);
        }
        A::Expr::Switch { scrutinee, cases, default } => {
            h.tag(36);
            hash_expr(h, &scrutinee.node);
            h.usizev(cases.len());
            for c in cases {
                hash_pattern(h, &c.pattern);
                match &c.guard {
                    Some(g) => {
                        h.boolv(true);
                        hash_expr(h, &g.node);
                    }
                    None => h.boolv(false),
                }
                match &c.body {
                    A::SwitchExprBody::Expr(x) => {
                        h.tag(1);
                        hash_expr(h, &x.node);
                    }
                    A::SwitchExprBody::Block(b) => {
                        h.tag(2);
                        hash_block(h, b);
                    }
                }
            }
            match default {
                Some(A::SwitchExprBody::Expr(x)) => {
                    h.tag(1);
                    hash_expr(h, &x.node);
                }
                Some(A::SwitchExprBody::Block(b)) => {
                    h.tag(2);
                    hash_block(h, b);
                }
                None => h.tag(3),
            }
        }
    }
}

fn fn_body_hash(body: &A::FnBody) -> u64 {
    let mut h = BodyHasher::new();
    hash_fn_body(&mut h, body);
    h.0
}

fn block_hash(block: &A::Block) -> u64 {
    let mut h = BodyHasher::new();
    hash_block(&mut h, block);
    h.0
}

fn collect<'a>(m: &'a A::Module, files: Option<&DeclFiles>, changed: Option<&BTreeSet<PathBuf>>) -> Tables<'a> {
    let include = |span: diagnostics::Span| -> bool {
        match (files, changed) {
            (Some(files), Some(changed)) => decl_file(files, span)
                .map(|path| changed.contains(&path))
                .unwrap_or(true),
            _ => true,
        }
    };
    let mut t = Tables {
        fns: BTreeMap::new(),
        types: BTreeMap::new(),
        consts: BTreeMap::new(),
        bodies: BTreeMap::new(),
    };
    for d in m.decls.iter() {
        match &d.node {
            A::Decl::Fn(f) => {
                if include(d.span) {
                    t.fns.insert(f.name.to_string(), f);
                    t.bodies.insert(f.name.to_string(), fn_body_hash(&f.body));
                }
            }
            A::Decl::Class { name, members, .. }
            | A::Decl::Struct { name, members, .. }
            | A::Decl::Trait { name, members, .. }
            | A::Decl::Interface { name, members, .. } => {
                if !include(d.span) {
                    continue;
                }
                let (fields, methods) = member_shapes(members);
                t.types.insert(name.to_string(), TypeShape { fields, methods, variants: Vec::new() });
                for member in members {
                    if !include(member.span) {
                        continue;
                    }
                    match &member.node {
                        A::ClassMember::Method(f) => {
                            t.bodies.insert(format!("{name}.{}", f.name), fn_body_hash(&f.body));
                        }
                        A::ClassMember::Init { body, .. } => {
                            t.bodies.insert(format!("{name}.init"), block_hash(body));
                        }
                        A::ClassMember::Deinit(body) => {
                            t.bodies.insert(format!("{name}.deinit"), block_hash(body));
                        }
                        A::ClassMember::OnReload { body, .. } => {
                            t.bodies.insert(format!("{name}.onReload"), block_hash(body));
                        }
                        _ => {}
                    }
                }
            }
            A::Decl::Enum { name, members, .. } => {
                if !include(d.span) {
                    continue;
                }
                let variants = members.iter().map(|e| (e.name.to_string(), e.payload.clone())).collect();
                t.types.insert(name.to_string(), TypeShape { fields: Vec::new(), methods: Vec::new(), variants });
            }
            A::Decl::Record { name, fields, .. } => {
                if !include(d.span) {
                    continue;
                }
                let fields = fields.iter().map(|f| (f.name.to_string(), Some(f.ty.clone()))).collect();
                t.types.insert(name.to_string(), TypeShape { fields, methods: Vec::new(), variants: Vec::new() });
            }
            A::Decl::Extension { target, members, .. } => {
                if !include(d.span) {
                    continue;
                }
                let (fields, methods) = member_shapes(members);
                let key = format!("extension:{target:?}");
                t.types.insert(key, TypeShape { fields, methods, variants: Vec::new() });
            }
            A::Decl::Const { name, ty, .. } => {
                if include(d.span) {
                    t.consts.insert(name.to_string(), ty.clone());
                }
            }
            _ => {}
        }
    }
    t
}

fn first_diff<V: PartialEq>(a: &BTreeMap<String, V>, b: &BTreeMap<String, V>, what: &str) -> Option<String> {
    for (k, v) in a {
        match b.get(k) {
            Some(w) if w == v => {}
            Some(_) => return Some(format!("{what} `{k}` changed")),
            None => return Some(format!("{what} `{k}` removed")),
        }
    }
    for k in b.keys() {
        if !a.contains_key(k) {
            return Some(format!("{what} `{k}` added"));
        }
    }
    None
}

pub fn classify(
    old: &A::Module,
    new: &A::Module,
    files: Option<&DeclFiles>,
    changed: Option<&BTreeSet<PathBuf>>,
) -> Delta {
    let a = collect(old, files, changed);
    let b = collect(new, files, changed);
    if let Some(name) = first_diff(&a.types, &b.types, "type") {
        return Delta::Structural { name };
    }
    if let Some(name) = first_diff(&a.consts, &b.consts, "const") {
        return Delta::Structural { name };
    }
    if let Some(name) = first_diff_by(&a.fns, &b.fns, |f, g| fn_sig_key(f) == fn_sig_key(g), "fn") {
        return Delta::Structural { name };
    }
    let mut swapped = Vec::new();
    for (name, body) in &a.bodies {
        if b.bodies.get(name).is_some_and(|new| new != body) {
            swapped.push(name.clone());
        }
    }
    Delta::Pure { swapped }
}

fn first_diff_by<T>(a: &BTreeMap<String, T>, b: &BTreeMap<String, T>, eq: impl Fn(&T, &T) -> bool, what: &str) -> Option<String> {
    for (k, v) in a {
        match b.get(k) {
            Some(w) if eq(v, w) => {}
            Some(_) => return Some(format!("signature of {what} `{k}`")),
            None => return Some(format!("removed {what} `{k}`")),
        }
    }
    for k in b.keys() {
        if !a.contains_key(k) {
            return Some(format!("added {what} `{k}`"));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use frontend::parser::Parser;

    fn parse(src: &str) -> A::Module {
        Parser::parse_module(src).expect("test source parses")
    }

    #[test]
    fn body_only_edits_are_pure() {
        let old = parse("fn Main(): Int { return 1; }");
        let new = parse("fn Main(): Int { return 2; }");
        match classify(&old, &new, None, None) {
            Delta::Pure { swapped } => assert_eq!(swapped, vec!["Main".to_string()]),
            Delta::Structural { name } => panic!("expected a body swap, got {name}"),
        }
    }

    #[test]
    fn method_body_edits_are_pure_and_qualified() {
        let old = parse("class C { fn run(): Int { return 1; } }\nfn Main(): Int { return 1; }");
        let new = parse("class C { fn run(): Int { return 2; } }\nfn Main(): Int { return 1; }");
        match classify(&old, &new, None, None) {
            Delta::Pure { swapped } => assert_eq!(swapped, vec!["C.run".to_string()]),
            Delta::Structural { name } => panic!("expected a method swap, got {name}"),
        }
    }

    #[test]
    fn unchanged_modules_swap_nothing() {
        let module = parse("fn Main(): Int { return 1; }");
        match classify(&module, &module.clone(), None, None) {
            Delta::Pure { swapped } => assert!(swapped.is_empty(), "{swapped:?}"),
            Delta::Structural { name } => panic!("expected no change, got {name}"),
        }
    }

    #[test]
    fn added_functions_require_a_restart() {
        let old = parse("fn Main(): Int { return 1; }");
        let new = parse("fn Main(): Int { return 1; }\nfn Extra(): Int { return 2; }");
        match classify(&old, &new, None, None) {
            Delta::Structural { name } => assert!(name.contains("Extra"), "{name}"),
            Delta::Pure { swapped } => panic!("expected a restart, got {swapped:?}"),
        }
    }

    #[test]
    fn span_shifts_do_not_mark_bodies_changed() {
        let old = parse("fn Main(): Int { return 1; }\nfn helper(): Int { return 2; }");
        let shifted = parse("\n\nfn Main(): Int { return 1; }\nfn helper(): Int { return 2; }");
        match classify(&old, &shifted, None, None) {
            Delta::Pure { swapped } => assert!(swapped.is_empty(), "{swapped:?}"),
            Delta::Structural { name } => panic!("expected no change, got {name}"),
        }
        let edited = parse("\n\nfn Main(): Int { return 1; }\nfn helper(): Int { return 3; }");
        match classify(&old, &edited, None, None) {
            Delta::Pure { swapped } => assert_eq!(swapped, vec!["helper".to_string()]),
            Delta::Structural { name } => panic!("expected helper swap, got {name}"),
        }
    }

    #[test]
    fn nested_body_edits_are_detected() {
        let old = parse("fn Main(): Int { let xs = [1, 2]; if xs[0] == 1 { return 1; } return 0; }");
        let new = parse("fn Main(): Int { let xs = [1, 3]; if xs[0] == 1 { return 1; } return 0; }");
        match classify(&old, &new, None, None) {
            Delta::Pure { swapped } => assert_eq!(swapped, vec!["Main".to_string()]),
            Delta::Structural { name } => panic!("expected Main swap, got {name}"),
        }
    }

    #[test]
    fn type_shape_changes_require_a_restart() {
        let old = parse("class C { let x: Int }\nfn Main(): Int { return 1; }");
        let new = parse("class C { let x: Bool }\nfn Main(): Int { return 1; }");
        match classify(&old, &new, None, None) {
            Delta::Structural { name } => assert!(name.contains("type"), "{name}"),
            Delta::Pure { swapped } => panic!("expected a restart, got {swapped:?}"),
        }
    }
}

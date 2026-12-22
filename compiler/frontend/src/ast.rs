use diagnostics::{Diagnostic, Span};
use std::sync::{Arc, OnceLock};

#[derive(Clone, Debug)]
pub struct Spanned<T> {
    pub node: T,
    pub span: Span,
}

pub fn sp<T>(node: T, span: Span) -> Spanned<T> {
    Spanned { node, span }
}

// Shared empty docs: undocumented decls bump instead of allocating.
pub fn empty_docs() -> Arc<str> {
    static EMPTY: OnceLock<Arc<str>> = OnceLock::new();
    EMPTY.get_or_init(|| Arc::from("")).clone()
}

#[derive(Clone, Debug)]
pub struct Module {
    pub inner_attrs: Arc<[Attr]>,
    pub decls: Arc<[Arc<Spanned<Decl>>]>,
    pub docs: Arc<str>,
    pub warnings: Arc<[Diagnostic]>,
    // The prelude re-exports @std/io, so std.collections can be in the
    // merged module without an explicit import. Map literals keep their
    // explicit-import contract through this flag.
    pub explicit_std_collections: bool,
}

impl Module {
    pub fn decl_at_mut(&mut self, idx: usize) -> &mut Spanned<Decl> {
        Arc::make_mut(&mut Arc::make_mut(&mut self.decls)[idx])
    }
}

#[derive(Clone, Debug)]
pub struct Attr {
    pub inner: bool,
    pub name: Arc<str>,
    pub args: Vec<Spanned<Expr>>,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Visibility {
    Export,
    Internal,
    Private,
}

pub type Access = Visibility;

#[derive(Clone, Debug)]
pub enum Decl {
    Class {
        access: Access,
        name: Arc<str>,
        type_params: Vec<Arc<str>>,
        extends: Option<Type>,
        with: Vec<Type>,
        members: Vec<Spanned<ClassMember>>,
        attrs: Vec<Attr>,
        docs: Arc<str>,
    },
    Struct {
        access: Access,
        name: Arc<str>,
        type_params: Vec<Arc<str>>,
        members: Vec<Spanned<ClassMember>>,
        attrs: Vec<Attr>,
        docs: Arc<str>,
    },
    Trait {
        access: Access,
        name: Arc<str>,
        members: Vec<Spanned<ClassMember>>,
        docs: Arc<str>,
    },
    Interface {
        access: Access,
        name: Arc<str>,
        type_params: Vec<Arc<str>>,
        members: Vec<Spanned<ClassMember>>,
        docs: Arc<str>,
    },
    Extension {
        access: Access,
        target: Type,
        members: Vec<Spanned<ClassMember>>,
        docs: Arc<str>,
    },
    Enum {
        access: Access,
        name: Arc<str>,
        type_params: Vec<Arc<str>>,
        members: Vec<EnumMember>,
        attrs: Vec<Attr>,
        docs: Arc<str>,
    },
    Record {
        access: Access,
        name: Arc<str>,
        type_params: Vec<Arc<str>>,
        fields: Vec<RecordField>,
        attrs: Vec<Attr>,
        docs: Arc<str>,
    },
    Fn(FnDecl),
    Const {
        access: Access,
        name: Arc<str>,
        ty: Option<Type>,
        value: Spanned<Expr>,
        docs: Arc<str>,
    },
    Import(ImportDecl),
    ExportFrom(ExportFromDecl),
    ExportList(Vec<ExportSpecifier>),
    ExportDefault(ExportDefaultDecl),
    Stmt(Box<Spanned<Stmt>>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportSource {
    Module(String),
    Native(String),
    Runtime(String),
    Json(String),
    Toml(String),
    Rust(String),
}

#[derive(Clone, Debug)]
pub struct NativeFnSig {
    pub name: Arc<str>,
    pub params: Vec<Param>,
    pub ret: Option<Type>,
    pub alias: Option<Arc<str>>,
    pub receiver: Option<Arc<str>>,
    pub template: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ImportSpecifier {
    pub name: Arc<str>,
    pub alias: Option<Arc<str>>,
    pub is_export: bool,
    pub native_fn: Option<NativeFnSig>,
}

#[derive(Clone, Debug)]
pub enum ImportClause {
    Named(Vec<ImportSpecifier>),
    Default(Arc<str>),
    DefaultAndNamed(Arc<str>, Vec<ImportSpecifier>),
    Namespace(Arc<str>),
    Star,
    SideEffect,
}

#[derive(Clone, Debug)]
pub struct ImportDecl {
    pub clause: ImportClause,
    pub source: ImportSource,
    pub source_span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportSpecifier {
    pub name: Arc<str>,
    pub alias: Option<Arc<str>>,
}

#[derive(Clone, Debug)]
pub enum ExportClause {
    Named(Vec<ExportSpecifier>),
    All { alias: Option<Arc<str>> },
    Native(Vec<NativeFnSig>),
}

#[derive(Clone, Debug)]
pub struct ExportFromDecl {
    pub clause: ExportClause,
    pub source: ImportSource,
    pub source_span: Span,
}

#[derive(Clone, Debug)]
pub struct ExportDefaultDecl {
    pub expr: Spanned<Expr>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct RecordField {
    pub name: Arc<str>,
    pub ty: Type,
}

#[derive(Clone, Debug)]
pub struct EnumMember {
    pub name: Arc<str>,
    pub payload: Vec<Type>,
    pub docs: Arc<str>,
}

#[derive(Clone, Debug)]
pub enum ClassMember {
    Field(FieldDecl),
    Method(FnDecl),
    Init {
        params: Vec<Param>,
        body: Block,
    },
    Deinit(Block),
    OnReload {
        params: Vec<Param>,
        body: Block,
    },
}

#[derive(Clone, Debug)]
pub struct FieldDecl {
    pub access: Access,
    pub mutable: bool,
    pub name: Arc<str>,
    pub ty: Option<Type>,
    pub value: Option<Spanned<Expr>>,
    pub attrs: Vec<Attr>,
    pub docs: Arc<str>,
}

#[derive(Clone, Debug)]
pub struct FnDecl {
    pub access: Access,
    pub name: Arc<str>,
    pub type_params: Vec<Arc<str>>,
    pub params: Vec<Param>,
    pub ret: Option<Type>,
    pub throws: bool,
    pub is_unsafe: bool,
    pub is_async: bool,
    pub is_static: bool,
    pub is_test: bool,
    pub is_bench: bool,
    pub is_macro: bool,
    pub body: FnBody,
    pub attrs: Vec<Attr>,
    pub docs: Arc<str>,
}

#[derive(Clone, Debug)]
pub enum FnBody {
    Block(Block),
    Expr(Box<Spanned<Expr>>),
}

#[derive(Clone, Debug)]
pub struct Param {
    pub name: Arc<str>,
    pub span: Span,
    pub ty: Option<Type>,
    pub default: Option<Spanned<Expr>>,
    pub promote: bool,
    pub by_ref: bool,
    pub by_mut: bool,
}

#[derive(Clone, Debug)]
pub struct Block {
    pub attrs: Vec<Attr>,
    pub stmts: Vec<Spanned<Stmt>>,
}

#[derive(Clone, Debug)]
pub enum Stmt {
    Var {
        mutable: bool,
        is_static: bool,
        is_threadlocal: bool,
        name: Arc<str>,
        ty: Option<Type>,
        value: Spanned<Expr>,
    },
    DestructureTuple {
        names: Vec<Arc<str>>,
        ty: Option<Type>,
        value: Spanned<Expr>,
    },
    DestructureRecord {
        fields: Vec<(Arc<str>, Arc<str>)>,
        rest: Option<Arc<str>>,
        value: Spanned<Expr>,
    },
    DestructureArray {
        names: Vec<Arc<str>>,
        rest: Option<Arc<str>>,
        value: Spanned<Expr>,
    },
    Assign {
        target: Spanned<Expr>,
        op: AssignOp,
        value: Spanned<Expr>,
    },
    Expr(Spanned<Expr>),
    If {
        cond: IfCond,
        then: Block,
        otherwise: Option<Else>,
    },
    For {
        binding: ForBinding,
        iter: Spanned<Expr>,
        body: Block,
    },
    While {
        cond: Spanned<Expr>,
        body: Block,
    },
    DoWhile {
        body: Block,
        cond: Spanned<Expr>,
    },
    Switch {
        scrutinee: Spanned<Expr>,
        cases: Vec<SwitchCase>,
        default: Option<Vec<Spanned<Stmt>>>,
    },
    Return(Option<Spanned<Expr>>),
    Break,
    Continue,
    Fallthrough,
    Pass,
    Empty,
    Assert(Spanned<Expr>),
    Defer(Block),
    Guard {
        name: Arc<str>,
        value: Spanned<Expr>,
        otherwise: Block,
    },
    Try {
        body: Block,
        catch: Option<(Arc<str>, Block)>,
        finally: Option<Block>,
    },
    Throw(Option<Spanned<Expr>>),
    UnsafeBlock(Block),
    ArenaBlock {
        arena: Spanned<Expr>,
        body: Block,
    },
    Slot {
        name: Arc<str>,
        body: Block,
    },
    Spread {
        value: Spanned<Expr>,
    },
}

#[derive(Clone, Debug)]
pub enum IfCond {
    Expr(Spanned<Expr>),
    Let { name: Arc<str>, value: Spanned<Expr> },
}

#[derive(Clone, Debug)]
pub enum Else {
    Block(Block),
    If(Box<Spanned<Stmt>>),
}

#[derive(Clone, Debug)]
pub enum ForBinding {
    One(Arc<str>),
    Many(Vec<Arc<str>>),
}

#[derive(Clone, Debug)]
pub struct SwitchCase {
    pub pattern: Pattern,
    pub guard: Option<Spanned<Expr>>,
    pub body: Vec<Spanned<Stmt>>,
}

#[derive(Clone, Debug)]
pub struct SwitchExprCase {
    pub pattern: Pattern,
    pub guard: Option<Spanned<Expr>>,
    pub body: SwitchExprBody,
}

#[derive(Clone, Debug)]
pub enum SwitchExprBody {
    Expr(Box<Spanned<Expr>>),
    Block(Block),
}

#[derive(Clone, Debug)]
pub enum Pattern {
    Literal(Spanned<Expr>),
    Range {
        lo: Box<Spanned<Expr>>,
        hi: Box<Spanned<Expr>>,
        inclusive: bool,
    },
    Is(Type),
    Enum {
        path: Vec<Arc<str>>,
        args: Vec<Pattern>,
    },
    Wildcard,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AssignOp {
    Eq,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    PercentEq,
    ShlEq,
    ShrEq,
    ZshrEq,
}

#[derive(Clone, Debug)]
pub struct ArrayElem {
    pub spread: bool,
    pub expr: Spanned<Expr>,
}

#[derive(Clone, Debug)]
pub enum RecordEntry {
    Field(Arc<str>, Spanned<Expr>),
    Spread(Spanned<Expr>),
}

#[derive(Clone, Debug)]
pub enum MapEntry {
    Field(Arc<str>, Spanned<Expr>),
    Spread(Spanned<Expr>),
}

impl RecordEntry {
    pub fn value(&self) -> &Spanned<Expr> {
        match self {
            RecordEntry::Field(_, v) | RecordEntry::Spread(v) => v,
        }
    }

    pub fn map_value(self, f: impl FnOnce(Spanned<Expr>) -> Spanned<Expr>) -> RecordEntry {
        match self {
            RecordEntry::Field(n, v) => RecordEntry::Field(n, f(v)),
            RecordEntry::Spread(v) => RecordEntry::Spread(f(v)),
        }
    }

    pub fn value_mut(&mut self) -> &mut Spanned<Expr> {
        match self {
            RecordEntry::Field(_, v) | RecordEntry::Spread(v) => v,
        }
    }
}

impl MapEntry {
    pub fn value(&self) -> &Spanned<Expr> {
        match self {
            MapEntry::Field(_, v) | MapEntry::Spread(v) => v,
        }
    }

    pub fn map_value(self, f: impl FnOnce(Spanned<Expr>) -> Spanned<Expr>) -> MapEntry {
        match self {
            MapEntry::Field(n, v) => MapEntry::Field(n, f(v)),
            MapEntry::Spread(v) => MapEntry::Spread(f(v)),
        }
    }

    pub fn value_mut(&mut self) -> &mut Spanned<Expr> {
        match self {
            MapEntry::Field(_, v) | MapEntry::Spread(v) => v,
        }
    }
}

#[derive(Clone, Debug)]
pub enum Expr {
    Ident(Arc<str>),
    This,
    Super,
    Bool(bool),
    Null,
    Int(i64),
    UInt(u64),
    Bytes(Vec<u8>),
    Float(f64),
    Interp(Vec<InterpPart>),
    Array(Vec<ArrayElem>),
    Record(Vec<RecordEntry>),
    MapLiteral(Vec<MapEntry>),
    Binary {
        op: BinOp,
        lhs: Box<Spanned<Expr>>,
        rhs: Box<Spanned<Expr>>,
    },
    Unary {
        op: UnOp,
        rhs: Box<Spanned<Expr>>,
    },
    Postfix {
        op: PostfixOp,
        expr: Box<Spanned<Expr>>,
    },
    Ternary {
        cond: Box<Spanned<Expr>>,
        then: Box<Spanned<Expr>>,
        otherwise: Box<Spanned<Expr>>,
    },
    Coalesce {
        lhs: Box<Spanned<Expr>>,
        rhs: Box<Spanned<Expr>>,
    },
    OptChain {
        base: Box<Spanned<Expr>>,
        field: Arc<str>,
    },
    OptCall {
        base: Box<Spanned<Expr>>,
        field: Arc<str>,
        args: Vec<CallArg>,
    },
    Range {
        lo: Box<Spanned<Expr>>,
        hi: Box<Spanned<Expr>>,
        inclusive: bool,
    },
    Call {
        callee: Box<Spanned<Expr>>,
        type_args: Vec<Type>,
        args: Vec<CallArg>,
        trailing: Option<Block>,
    },
    New {
        target: Arc<str>,
        type_args: Vec<Type>,
        args: Vec<CallArg>,
    },
    Index {
        base: Box<Spanned<Expr>>,
        index: Box<Spanned<Expr>>,
    },
    Member {
        base: Box<Spanned<Expr>>,
        field: Arc<str>,
    },
    Cast {
        expr: Box<Spanned<Expr>>,
        ty: Box<Type>,
    },
    Is {
        base: Box<Spanned<Expr>>,
        target: Box<Type>,
    },
    ImplicitMember(Vec<Arc<str>>),
    Macro {
        name: Arc<str>,
        args: Vec<Spanned<Expr>>,
        bracket: bool,
    },
    Closure {
        decay: bool,
        is_async: bool,
        params: Vec<Param>,
        ret: Option<Box<Type>>,
        throws: bool,
        body: FnBody,
    },
    UnsafeBlock(Block),
    Await(Box<Spanned<Expr>>),
    Propagate(Box<Spanned<Expr>>),
    Tuple(Vec<Spanned<Expr>>),
    TupleGet {
        base: Box<Spanned<Expr>>,
        index: usize,
    },
    Switch {
        scrutinee: Box<Spanned<Expr>>,
        cases: Vec<SwitchExprCase>,
        default: Option<SwitchExprBody>,
    },
    RegexLit {
        pattern: String,
        flags: String,
        span: Span,
    },
    Markup(Box<MarkupExpr>),
}

#[derive(Clone, Debug)]
pub struct MarkupExpr {
    pub callee: Option<Box<Spanned<Expr>>>,
    pub type_args: Vec<Type>,
    pub attrs: Vec<MarkupAttr>,
    pub children: Vec<MarkupChild>,
    pub self_closing: bool,
    pub close_span: Option<Span>,
}

#[derive(Clone, Debug)]
pub struct MarkupAttr {
    pub name: Arc<str>,
    pub name_span: Span,
    pub value: Option<Spanned<Expr>>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum MarkupChild {
    Text { text: String, span: Span },
    Expr(Spanned<Expr>),
    Element(Spanned<Expr>),
}

const _: () = assert!(std::mem::size_of::<Expr>() <= 104);

#[derive(Clone, Debug)]
pub enum InterpPart {
    Text(String),
    Expr(Spanned<Expr>),
}

#[derive(Clone, Debug)]
pub struct CallArg {
    pub name: Option<Arc<str>>,
    pub value: Spanned<Expr>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    Zshr,
    Eq,
    NotEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    And,
    Or,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
    BitNot,
    AddrOf,
    Deref,
    PreInc,
    PreDec,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PostfixOp {
    PostInc,
    PostDec,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Type {
    pub path: Vec<Arc<str>>,
    pub args: Vec<Type>,
    pub nullable: bool,
    pub fn_sig: Option<FnType>,
    pub tuple: Vec<Type>,
    pub union: Vec<Type>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FnType {
    pub params: Vec<Type>,
    pub ret: Option<Box<Type>>,
}

impl Type {
    pub fn named(name: &str) -> Type {
        Type {
            path: vec![Arc::from(name)],
            args: Vec::new(),
            nullable: false,
            fn_sig: None,
            tuple: Vec::new(),
            union: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloned_module_shares_decl_arcs() {
        let span = Span { start: 0, end: 1 };
        let module = Module {
            inner_attrs: Arc::from(Vec::new()),
            decls: Arc::from(vec![Arc::new(sp(
                Decl::Const {
                    access: Access::Internal,
                    name: "x".into(),
                    ty: None,
                    value: sp(Expr::Int(0), span),
                    docs: empty_docs(),
                },
                span,
            ))]),
            docs: Arc::from(""),
            warnings: Arc::from(Vec::new()),
            explicit_std_collections: false,
        };
        let cloned = module.clone();
        assert!(Arc::ptr_eq(&module.decls, &cloned.decls));
        assert!(Arc::ptr_eq(&module.decls[0], &cloned.decls[0]));
    }
}

use crate::ast::*;
use diagnostics::{Code, Diagnostic, Span};
use std::borrow::Cow;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::Arc;
use super::{ScopeCheck, VarInfo, array_elem, array_element, builtin_method_sig, canon_ty, is_higher_order, is_removed_poll_base, promise_inner, removed_replacement, scope_builtin, starts_uppercase, ty_name};

// The parser bounds nested expressions, but member, index, call, and cast
// chains are built iteratively and can be arbitrarily long. The walker
// recurses through them, so it needs its own budget to avoid a stack
// overflow on untrusted input. Match the parser budget so both passes
// reject the same shapes.
const MAX_WALK_DEPTH: u32 = 64;

thread_local! {
    static WALK_DEPTH: Cell<u32> = const { Cell::new(0) };
}

struct WalkDepth;

impl Drop for WalkDepth {
    fn drop(&mut self) {
        WALK_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

fn canonical_unsigned(name: &str) -> &str {
    match crate::prelude::short_name(name) {
        "UInt64" => "UInt",
        "Byte" => "UInt8",
        other => other,
    }
}

fn unsigned_width(name: &str) -> Option<u32> {
    match crate::prelude::short_name(name) {
        "Byte" | "UInt8" => Some(8),
        "UInt16" => Some(16),
        "UInt32" => Some(32),
        "UInt" | "UInt64" => Some(64),
        _ => None,
    }
}

fn short_ty_name(t: &Type) -> Option<String> {
    ty_name(t).map(|t| {
        let short = crate::prelude::short_name(&t);
        if short.len() == t.len() {
            t
        } else {
            short.to_string()
        }
    })
}

fn dotted_ident_path(e: &Expr) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    let mut cur = e;
    loop {
        match cur {
            Expr::Ident(n) => {
                parts.push(n);
                parts.reverse();
                return Some(parts.join("."));
            }
            Expr::Member { base, field } => {
                parts.push(field);
                cur = &base.node;
            }
            _ => return None,
        }
    }
}

fn int_literal_value(e: &Expr) -> Option<i128> {
    let mut cur = e;
    let mut neg = false;
    loop {
        match cur {
            Expr::Int(v) => return Some(if neg { -(*v as i128) } else { *v as i128 }),
            Expr::UInt(v) => return Some(if neg { -(*v as i128) } else { *v as i128 }),
            Expr::Unary { op: UnOp::Neg, rhs } => {
                neg = !neg;
                cur = &rhs.node;
            }
            _ => return None,
        }
    }
}

fn str_literal_value(e: &Expr) -> Option<String> {
    let Expr::Interp(parts) = e else {
        return None;
    };
    let mut text = String::new();
    for part in parts {
        match part {
            InterpPart::Text(t) => text.push_str(t),
            InterpPart::Expr(_) => return None,
        }
    }
    Some(text)
}

fn rootasm_callee(e: &Expr) -> Option<(String, String, bool)> {
    let Expr::Call { callee, .. } = e else {
        return None;
    };
    match &callee.node {
        Expr::Member { base, field } => {
            let path = dotted_ident_path(&base.node)?;
            let root = path.rsplit('.').next().unwrap_or(path.as_str()).to_string();
            Some((root, field.to_string(), true))
        }
        Expr::Ident(name) => {
            let last = name.rsplit('.').next().unwrap_or(name).to_string();
            Some((last.clone(), last, false))
        }
        _ => None,
    }
}

fn rootasm_call_allowed(e: &Expr) -> bool {
    let Some((root, _, member_form)) = rootasm_callee(e) else {
        return false;
    };
    if member_form {
        matches!(
            root.as_str(),
            "X86Asm" | "A64Asm" | "Ports" | "Msrs" | "Cpuid" | "Paging" | "SysRegs" | "Cache"
                | "Interrupts"
        )
    } else {
        matches!(root.as_str(), "mem" | "read" | "sym" | "label")
    }
}

fn target_feature_allowlist(arch: sysroot::target::Arch) -> &'static [&'static str] {
    match arch {
        sysroot::target::Arch::X86_64 => &[
            "sse", "sse2", "ssse3", "sse4.1", "sse4.2", "avx", "avx2", "avx512f",
            "avx512bw", "avx512cd", "avx512dq", "avx512vl", "avx512vbmi", "avx512vbmi2",
            "avx512vnni", "avx512bitalg", "avx512ifma", "fma", "f16c", "bmi", "bmi2",
            "aes", "sha", "pclmul", "vaes", "vpclmulqdq", "gfni", "popcnt", "lzcnt",
            "movbe", "rdrand", "rdseed", "adx", "xsave", "xsaveopt", "avx512fp16",
            "amx-tile", "amx-bf16", "amx-int8",
        ],
        sysroot::target::Arch::Aarch64 => &[
            "aes", "sha2", "sha3", "sm4", "fp16", "dotprod", "sve", "sve2", "sme", "rng",
            "lse", "crc",
        ],
        sysroot::target::Arch::Wasm32 => &["simd128", "relaxed-simd"],
    }
}

fn body_return_type(ret: Option<&Type>, is_async: bool) -> Option<String> {
    let ty = ret.and_then(ty_name)?;
    if is_async {
        Some(promise_inner(&ty).unwrap_or(ty))
    } else {
        Some(ty)
    }
}

fn enter_walk() -> Option<WalkDepth> {
    WALK_DEPTH.with(|d| {
        let depth = d.get();
        if depth >= MAX_WALK_DEPTH {
            None
        } else {
            d.set(depth + 1);
            Some(WalkDepth)
        }
    })
}

impl<'a> ScopeCheck<'a> {
    fn lookup(&self, name: &str) -> Option<Option<String>> {
        for s in self.scopes.iter().rev() {
            if let Some(info) = s.get(name) {
                return Some(info.ty.clone());
            }
        }
        if self.globals.contains(name) || scope_builtin(name) {
            return Some(None);
        }
        if crate::prelude::provides(name) {
            return Some(None);
        }
        None
    }

    fn lookup_elem(&self, name: &str) -> Option<String> {
        for s in self.scopes.iter().rev() {
            if let Some(info) = s.get(name) {
                return info.elem.clone();
            }
        }
        None
    }

    fn use_name(&mut self, name: &str) -> bool {
        for s in self.scopes.iter().rev() {
            if s.contains_key(name) {
                return true;
            }
        }
        if self.globals.contains(name) || scope_builtin(name) {
            return true;
        }
        if crate::prelude::provides(name) {
            let short = crate::prelude::short_name(name);
            if !self.used_prelude.contains(short) {
                self.used_prelude.insert(Arc::from(short));
            }
            return true;
        }
        false
    }

    fn shadowed(&self, name: &str) -> bool {
        self.scopes.iter().rev().any(|s| s.contains_key(name))
            || self.globals.contains(name)
            || scope_builtin(name)
    }

    fn shadowed_local(&self, name: &str) -> bool {
        self.scopes.iter().rev().any(|s| s.contains_key(name))
    }

    fn deny_removed_value(&mut self, name: &str, span: Span) -> bool {
        let short = crate::prelude::short_name(name);
        let (what, hint) = match short {
            "Option" => (
                "`Option<T>` has been removed",
                "use `T?` and `null` instead",
            ),
            "Some" => (
                "`Option.Some` has been removed",
                "use the value directly with a nullable type (`T?`)",
            ),
            "None" => ("`Option.None` has been removed", "use `null` instead"),
            _ => return false,
        };
        if self.shadowed(short) || (short != name && self.shadowed(name)) {
            return false;
        }
        self.diags.push(
            Diagnostic::new(Code::E303, what)
                .with_span(self.span(span))
                .with_hint(hint),
        );
        true
    }

    pub(super) fn deny_removed_ty(&mut self, t: &Type, span: Span) {
        if let Some(last) = t.path.last() {
            let short = crate::prelude::short_name(last);
            let msg = if t.path.len() > 1 {
                let joined = t.path.iter().map(|s| &**s).collect::<Vec<_>>().join(".");
                self.deprecated_types
                    .get(joined.as_str())
                    .cloned()
                    .or_else(|| self.deprecated_types.get(short).cloned())
            } else {
                self.deprecated_types.get(short).cloned()
            };
            if let Some(msg) = msg {
                self.deprecated_diag(short, &msg, span);
            }
        }
        if let Some(head) = t.path.first() {
            if &**head == "Option" && !self.shadowed(head) {
                self.diags.push(
                    Diagnostic::new(Code::E303, "`Option<T>` has been removed")
                        .with_span(self.span(span))
                        .with_hint("use `T?` and `null` instead"),
                );
            } else if let Some(replacement) = removed_replacement(head) {
                if !self.shadowed(head) {
                    self.diags.push(
                        Diagnostic::new(Code::E303, format!("unresolved identifier `{head}`"))
                            .with_span(self.span(span))
                            .with_hint(format!("`{head}` was removed; use `{replacement}`")),
                    );
                }
            }
        }
        for a in &t.args {
            self.deny_removed_ty(a, span);
        }
        for x in &t.tuple {
            self.deny_removed_ty(x, span);
        }
        for x in &t.union {
            self.deny_removed_ty(x, span);
        }
        if let Some(sig) = t.fn_sig.as_ref() {
            for p in &sig.params {
                self.deny_removed_ty(p, span);
            }
            if let Some(r) = sig.ret.as_ref() {
                self.deny_removed_ty(r, span);
            }
        }
    }

    fn note_ty(&mut self, t: &Type) {
        if let Some(head) = t.path.first() {
            self.use_name(head);
        }
        for a in &t.args {
            self.note_ty(a);
        }
        for x in &t.tuple {
            self.note_ty(x);
        }
        for x in &t.union {
            self.note_ty(x);
        }
        if let Some(sig) = t.fn_sig.as_ref() {
            for p in &sig.params {
                self.note_ty(p);
            }
            if let Some(r) = sig.ret.as_ref() {
                self.note_ty(r);
            }
        }
    }

    fn declare(&mut self, name: Arc<str>, ty: Option<String>, mutable: bool) {
        if let Some(s) = self.scopes.last_mut() {
            s.insert(name, VarInfo { ty, elem: None, mutable });
        }
    }

    fn declare_elem(&mut self, name: &str, elem: Option<String>) {
        if elem.is_none() {
            return;
        }
        for s in self.scopes.iter_mut().rev() {
            if let Some(info) = s.get_mut(name) {
                info.elem = elem;
                return;
            }
        }
    }

    fn binding_mutable(&self, name: &str) -> Option<bool> {
        for s in self.scopes.iter().rev() {
            if let Some(info) = s.get(name) {
                return Some(info.mutable);
            }
        }
        None
    }

    fn undefine(&mut self, name: &str) {
        for s in self.scopes.iter_mut().rev() {
            if let Some(info) = s.get_mut(name) {
                info.ty = None;
                info.elem = None;
                return;
            }
        }
    }

    pub(super) fn span(&self, s: Span) -> Span {
        if s.start == 0 && s.end == 0 {
            self.stmt_span
        } else {
            s
        }
    }

    fn err_undefined(&mut self, name: &str, span: Span) {
        if self.in_rootasm {
            return;
        }
        let span = self.span(span);
        let hint = if name.starts_with("__rnx_") {
            "runtime internals are declared per module with `import { fn name(params): Ret } from runtime \"mod\"` inside registry-verified `@std/*` only; user code must call the owning `@std/*` wrapper"
        } else if self.let_names.contains(name) {
            "a `let` in another function (or at the top level) stays local to it; share the value with `const` or pass it as a parameter"
        } else {
            "declare the variable with `let` or check the spelling"
        };
        self.diags.push(
            Diagnostic::new(Code::E303, format!("undefined variable `{name}`"))
                .with_span(span)
                .with_hint(hint),
        );
    }

    fn check_builtin_method(&mut self, base_ty: &str, method: &str, args: &[CallArg], span: Span) {
        let base = crate::prelude::short_name(base_ty);
        if is_higher_order(base, method) {
            if args.len() != 1 {
                self.diags.push(
                    Diagnostic::new(Code::E108, format!("`{base}.{method}` takes 1 arg"))
                        .with_span(self.span(span)),
                );
                return;
            }
            self.check_closure_arg(base, method, args, span, base == "Array" && method == "filter");
            return;
        }
        let Some((arity, params, _)) = builtin_method_sig(base_ty, method) else {
            if let Some((mandatory, total)) = self.ext_arity(base, method) {
                if args.len() < mandatory || args.len() > total {
                    self.diags.push(
                        Diagnostic::new(Code::E108, format!("`{base}.{method}` takes {mandatory}..{total} args"))
                            .with_span(self.span(span)),
                    );
                }
                return;
            }
            self.diags.push(
                Diagnostic::new(Code::E108, format!("unknown method `{method}` on `{base}`"))
                    .with_span(self.span(span)),
            );
            return;
        };
        if base == "String" && method == "indexOf" {
            if args.len() != 1 && args.len() != 2 {
                self.diags.push(
                    Diagnostic::new(Code::E108, "`String.indexOf` takes 1..2 args")
                        .with_span(self.span(span)),
                );
                return;
            }
            let wants = if args.len() == 2 { vec!["String", "Int"] } else { vec!["String"] };
            for (arg, want) in args.iter().zip(wants.iter()) {
                if let Some(got) = self.infer(&arg.value.node) {
                    if canon_ty(&got) != canon_ty(want) {
                        self.diags.push(
                            Diagnostic::new(
                                Code::E108,
                                format!("`String.indexOf` needs a `{want}` argument, got `{got}`"),
                            )
                            .with_span(self.span(arg.value.span)),
                        );
                    }
                }
            }
            return;
        }
        if args.len() != arity {
            self.diags.push(
                Diagnostic::new(Code::E108, format!("`{base}.{method}` takes {arity} args"))
                    .with_span(self.span(span)),
            );
            return;
        }
        for (arg, want) in args.iter().zip(params.iter()) {
            if let Some(got) = self.infer(&arg.value.node) {
                if canon_ty(&got) != canon_ty(want.as_ref()) {
                    self.diags.push(
                        Diagnostic::new(
                            Code::E108,
                            format!("`{base}.{method}` needs a `{want}` argument, got `{got}`"),
                        )
                        .with_span(self.span(arg.value.span)),
                    );
                }
            }
        }
    }

    fn block_fills_array(params: Option<&Vec<(Arc<str>, Option<String>)>>) -> bool {
        params
            .and_then(|p| p.last())
            .and_then(|(_, t)| t.as_ref())
            .is_some_and(|t| t.contains("Array"))
    }

    fn method_arity(&self, base: &str, method: &str) -> Option<(usize, usize)> {
        self.methods.get(base).and_then(|m| m.get(method)).copied()
    }

    fn ext_arity(&self, base: &str, method: &str) -> Option<(usize, usize)> {
        self.extensions.get(base).and_then(|m| m.get(method)).copied()
    }

    fn method_or_ext_hints(
        &self,
        base: &str,
        method: &str,
        args: &[CallArg],
    ) -> Option<Vec<Option<String>>> {
        self.method_params
            .get(base)
            .and_then(|m| m.get(method))
            .or_else(|| self.ext_params.get(base).and_then(|m| m.get(method)))
            .map(|p| Self::arg_hints(p, args))
    }

    fn check_class_method(
        &mut self,
        base_ty: &str,
        method: &str,
        args: &[CallArg],
        span: Span,
        has_block: bool,
    ) {
        let base = crate::prelude::short_name(base_ty);
        if base == "Any" {
            return;
        }
        if let Some((mandatory, total)) = self.method_arity(base, method) {
            let extra = if has_block
                && Self::block_fills_array(
                    self.method_params.get(base).and_then(|m| m.get(method)),
                ) {
                1
            } else {
                0
            };
            let given = args.len() + extra;
            if given < mandatory || given > total {
                let what = if mandatory == total {
                    format!("`{base}.{method}` takes {mandatory} args")
                } else {
                    format!("`{base}.{method}` takes {mandatory}..{total} args")
                };
                self.diags.push(
                    Diagnostic::new(Code::E108, what).with_span(self.span(span)),
                );
            }
            return;
        }
        if let Some((mandatory, total)) = self.ext_arity(base, method) {
            let extra = if has_block
                && Self::block_fills_array(
                    self.ext_params.get(base).and_then(|m| m.get(method)),
                ) {
                1
            } else {
                0
            };
            let given = args.len() + extra;
            if given < mandatory || given > total {
                self.diags.push(
                    Diagnostic::new(Code::E108, format!("`{base}.{method}` takes {mandatory}..{total} args"))
                        .with_span(self.span(span)),
                );
            }
            return;
        }
        if self.known_types.contains(base) {
            if self.fields.get(base).is_some_and(|f| f.contains(method)) {
                return;
            }
            self.diags.push(
                Diagnostic::new(Code::E108, format!("unknown method `{method}` on `{base}`"))
                    .with_span(self.span(span)),
            );
        }
    }

    fn check_fn_arity(&mut self, name: &str, args: &[CallArg], span: Span, has_block: bool) {
        let Some((mandatory, total)) = self.fn_arity.get(name).cloned() else {
            return;
        };
        let extra = if has_block && Self::block_fills_array(self.fn_params.get(name)) {
            1
        } else {
            0
        };
        let given = args.len() + extra;
        if given >= mandatory && given <= total {
            return;
        }
        let what = if mandatory == total {
            format!("`{name}` takes {mandatory} args")
        } else {
            format!("`{name}` takes {mandatory}..{total} args")
        };
        self.diags.push(
            Diagnostic::new(Code::E108, what).with_span(self.span(span)),
        );
    }

    fn check_catalog_stub_new(&mut self, target: &str, span: Span) {
        let short = crate::prelude::short_name(target);
        let hint = match short {
            "Int" => "use an integer literal or the conversion `Int(x)`",
            "Float" | "Float64" => "use a float literal or the conversion `Float(x)`",
            "Float32" => "use a float literal or the conversion `Float32(x)`",
            "FastFloat" | "FastFloat64" => "use a plain `Float` value and convert with `asFast()`",
            "FastFloat32" => "use a plain `Float32` value and convert with `asFast()`",
            "Bool" => "use `true` or `false`",
            "String" | "Char" => "use a string literal",
            "Array" => "use an array literal such as `[1, 2, 3]`",
            "Map" | "Set" => "import the working collection from `@std/collections`",
            "Error" => "throw a `String` message instead",
            "Any" | "Void" => "`Any` and `Void` values are never constructed",
            "GenRef" => "use `GenRef.of(x)` or `GenRef.empty()`",
            "CPU" => "use `CPU.has(name)` for feature checks",
            "Target" => "read the comptime facts such as `Target.arch` and `Target.os`",
            "IO" => "call the static methods on the type, e.g. `IO.println(\"hi\")`",
            "Thread" => "use `Thread.spawn(fn)`",
            "ThreadPool" => "use `ThreadPool.new(workers)`",
            _ => return,
        };
        if self.ctors.contains_key(short) || self.ctors.contains_key(target) {
            return;
        }
        self.diags.push(
            Diagnostic::new(
                Code::E108,
                format!("`{short}` is a catalog stub type and cannot be instantiated with `new`"),
            )
            .with_span(self.span(span))
            .with_hint(hint),
        );
    }

    fn check_ctor_arity(&mut self, target: &str, args: &[CallArg], span: Span) {
        let short = crate::prelude::short_name(target);
        let Some((mandatory, total)) = self
            .ctors
            .get(target)
            .or_else(|| self.ctors.get(short))
            .cloned()
        else {
            return;
        };
        if args.len() >= mandatory && args.len() <= total {
            return;
        }
        let what = if mandatory == total {
            format!("`{short}.init` takes {mandatory} args")
        } else {
            format!("`{short}.init` takes {mandatory}..{total} args")
        };
        self.diags.push(
            Diagnostic::new(Code::E108, what).with_span(self.span(span)),
        );
    }

    fn arg_hints(params: &[(Arc<str>, Option<String>)], args: &[CallArg]) -> Vec<Option<String>> {
        let mut filled = vec![false; params.len()];
        let mut out = Vec::with_capacity(args.len());
        for a in args {
            if let Some(nm) = &a.name {
                match params.iter().position(|(pn, _)| &**pn == &**nm) {
                    Some(i) => {
                        filled[i] = true;
                        out.push(params[i].1.clone());
                    }
                    None => out.push(None),
                }
            } else {
                match filled.iter().position(|f| !f) {
                    Some(i) => {
                        filled[i] = true;
                        out.push(params[i].1.clone());
                    }
                    None => out.push(None),
                }
            }
        }
        out
    }

    fn walk_args_with(&mut self, hints: Option<Vec<Option<String>>>, args: &[CallArg]) {
        match hints {
            Some(hints) => {
                for (a, h) in args.iter().zip(hints) {
                    let outer = self.enum_hint.take();
                    self.enum_hint = h;
                    self.walk_expr(&a.value);
                    self.enum_hint = outer;
                }
            }
            None => {
                for a in args {
                    self.walk_expr(&a.value);
                }
            }
        }
    }

    pub(super) fn walk_with_hint(&mut self, hint: Option<String>, e: &Spanned<Expr>) {
        let outer = self.enum_hint.take();
        self.enum_hint = hint;
        self.walk_expr(e);
        self.enum_hint = outer;
    }

    fn variant_payload_hints(&self, exp: &str, vname: &str, nargs: usize) -> Vec<Option<String>> {
        let exp_short = crate::prelude::short_name(exp);
        let mut exp_args: Vec<String> = Vec::new();
        if let Some(start) = exp.find('<') {
            if let Some(end) = exp.rfind('>') {
                if end > start + 1 {
                    let inner = &exp[start + 1..end];
                    let mut depth = 0i32;
                    let mut seg_start = 0usize;
                    for (i, ch) in inner.char_indices() {
                        match ch {
                            '<' => depth += 1,
                            '>' => depth -= 1,
                            ',' if depth == 0 => {
                                exp_args.push(inner[seg_start..i].trim().to_string());
                                seg_start = i + 1;
                            }
                            _ => {}
                        }
                    }
                    let last = inner[seg_start..].trim();
                    if !last.is_empty() {
                        exp_args.push(last.to_string());
                    }
                }
            }
        }
        let mut payloads: Vec<Option<String>> = vec![None; nargs];
        let mut fill = |types: &[Option<String>]| {
            for (i, t) in types.iter().enumerate() {
                if i < nargs {
                    payloads[i] = t.clone();
                }
            }
        };
        for decl in self.module.decls.iter() {
            if let Decl::Enum { name, members: ms, type_params, .. } = &decl.node {
                if crate::prelude::short_name(&**name) != exp_short {
                    continue;
                }
                if let Some(m) = ms.iter().find(|m| crate::prelude::short_name(&m.name) == crate::prelude::short_name(vname)) {
                    let types: Vec<Option<String>> = m
                        .payload
                        .iter()
                        .map(|t| {
                            let n = ty_name(t);
                            match &n {
                                Some(s) => match type_params.iter().position(|p| &**p == s.as_str()) {
                                    Some(i) => exp_args.get(i).cloned(),
                                    None => n,
                                },
                                None => None,
                            }
                        })
                        .collect();
                    fill(&types);
                    return payloads;
                }
                return payloads;
            }
        }
        if exp_short == "Result" {
            match vname {
                "Ok" => fill(&[exp_args.first().cloned()]),
                "Err" => fill(&[exp_args.get(1).cloned()]),
                _ => {}
            }
        }
        payloads
    }

    fn check_implicit_member(&mut self, path: &[std::sync::Arc<str>], span: Span) {
        let Some(vname) = path.last() else {
            return;
        };
        let Some(exp) = self.enum_hint.as_deref() else {
            return;
        };
        let exp_short = crate::prelude::short_name(exp);
        let vshort = crate::prelude::short_name(vname);
        let mut found = false;
        for decl in self.module.decls.iter() {
            if let Decl::Enum { name, members: ms, .. } = &decl.node {
                if crate::prelude::short_name(&**name) == exp_short {
                    found = true;
                    if ms.iter().any(|m| crate::prelude::short_name(&m.name) == vshort) {
                        return;
                    }
                    break;
                }
            }
        }
        if !found {
            return;
        }
        let message = format!("unknown variant `.{vname}` for enum `{exp_short}`");
        let hint = format!("`{exp_short}` has no variant `.{vname}`");
        self.diags.push(
            Diagnostic::new(Code::E108, message)
                .with_span(self.span(span))
                .with_hint(hint),
        );
    }

    fn check_float_static(&mut self, method: &str, args: &[CallArg], span: Span) {
        let arity = match method {
            "isNaN" => 1,
            "nan" => 0,
            "fma" => 3,
            "fromBits" => 1,
            _ => {
                self.diags.push(
                    Diagnostic::new(Code::E108, format!("unknown static `Float.{method}`"))
                        .with_span(self.span(span)),
                );
                return;
            }
        };
        if args.len() != arity {
            self.diags.push(
                Diagnostic::new(Code::E108, format!("`Float.{method}` takes {arity} args"))
                    .with_span(self.span(span)),
            );
        }
    }

    fn check_cpu_static(&mut self, method: &str, args: &[CallArg], span: Span) {
        match method {
            "has" => {
                if args.len() != 1 {
                    self.diags.push(
                        Diagnostic::new(Code::E108, "`CPU.has` takes 1 arg")
                            .with_span(self.span(span)),
                    );
                    return;
                }
                let arg = &args[0];
                match str_literal_value(&arg.value.node) {
                    Some(name) => {
                        if crate::runtime::cpu_feature_index(&name).is_none() {
                            let known: Vec<&str> =
                                crate::runtime::CPU_FEATURES.iter().map(|(n, _)| *n).collect();
                            self.diags.push(
                                Diagnostic::new(
                                    Code::E108,
                                    format!("unknown CPU feature `{name}`"),
                                )
                                .with_span(self.span(arg.value.span))
                                .with_hint(format!("known features: {}", known.join(", "))),
                            );
                        }
                    }
                    None => {
                        self.diags.push(
                            Diagnostic::new(
                                Code::E108,
                                "`CPU.has` needs a string literal feature name",
                            )
                            .with_span(self.span(arg.value.span)),
                        );
                    }
                }
            }
            _ => {
                self.diags.push(
                    Diagnostic::new(Code::E108, format!("unknown static `CPU.{method}`"))
                        .with_span(self.span(span)),
                );
            }
        }
    }

    fn check_hw_arity(
        &mut self,
        cat: &str,
        method: &str,
        args: &[CallArg],
        arity: usize,
        span: Span,
    ) -> bool {
        if args.len() == arity {
            return true;
        }
        self.diags.push(
            Diagnostic::new(Code::E108, format!("`{cat}.{method}` takes {arity} args"))
                .with_span(self.span(span)),
        );
        false
    }

    fn check_hw_int_literal(&mut self, cat: &str, method: &str, arg: &CallArg, max: i64) {
        let Some(v) = int_literal_value(&arg.value.node) else {
            return;
        };
        if v < 0 || v > max as i128 {
            self.diags.push(
                Diagnostic::new(
                    Code::E108,
                    format!("`{cat}.{method}` needs an integer literal in 0..={max}, got `{v}`"),
                )
                .with_span(self.span(arg.value.span)),
            );
        }
    }

    fn check_hw_register_handler(&mut self, arg: &CallArg) {
        let ok = dotted_ident_path(&arg.value.node).is_some_and(|full| {
            let last = full.rsplit('.').next().unwrap_or(full.as_str());
            !self.shadowed_local(last)
                && !self.shadowed_local(full.as_str())
                && self.module.decls.iter().any(|d| {
                    matches!(&d.node, Decl::Fn(f)
                        if (&*f.name == full.as_str()
                            || f.name.rsplit('.').next() == Some(last))
                            && f.params.is_empty()
                            && f.ret.as_ref().is_none_or(|t| ty_name(t).as_deref() == Some("Void")))
                })
        });
        if !ok {
            self.diags.push(
                Diagnostic::new(
                    Code::E108,
                    "`register` handler must be a plain fn name with signature fn name(): Void",
                )
                .with_span(self.span(arg.value.span)),
            );
        }
    }

    fn check_hw_unknown(&mut self, cat: &str, method: &str, span: Span) {
        self.diags.push(
            Diagnostic::new(Code::E108, format!("unknown static `{cat}.{method}`"))
                .with_span(self.span(span)),
        );
    }

    fn check_interrupts_static(&mut self, method: &str, args: &[CallArg], span: Span) {
        match method {
            "register" => {
                if self.check_hw_arity("Interrupts", method, args, 2, span) {
                    self.check_hw_int_literal("Interrupts", method, &args[0], 255);
                    self.check_hw_register_handler(&args[1]);
                }
            }
            "enable" | "disable" | "enabled" => {
                self.check_hw_arity("Interrupts", method, args, 0, span);
            }
            "end" => {
                if self.check_hw_arity("Interrupts", method, args, 1, span) {
                    self.check_hw_int_literal("Interrupts", method, &args[0], 255);
                }
            }
            _ => self.check_hw_unknown("Interrupts", method, span),
        }
    }

    fn check_asm_static(&mut self, method: &str, args: &[CallArg], span: Span) {
        match method {
            "waitForInterrupt" | "pause" | "memoryBarrier" | "rdtsc" | "dsb" | "dmb"
            | "isb" => {
                self.check_hw_arity("Asm", method, args, 0, span);
            }
            _ => self.check_hw_unknown("Asm", method, span),
        }
    }

    fn check_ports_static(&mut self, method: &str, args: &[CallArg], span: Span) {
        if sysroot::target::active_target().arch != sysroot::target::Arch::X86_64 {
            self.diags.push(
                Diagnostic::new(Code::E108, "`Ports` is only available on x86_64 targets")
                    .with_span(self.span(span)),
            );
            return;
        }
        match method {
            "in" => {
                if self.check_hw_arity("Ports", method, args, 1, span) {
                    self.check_hw_int_literal("Ports", method, &args[0], 65535);
                }
            }
            "out" => {
                if self.check_hw_arity("Ports", method, args, 2, span) {
                    self.check_hw_int_literal("Ports", method, &args[0], 65535);
                    self.check_hw_int_literal("Ports", method, &args[1], 255);
                }
            }
            _ => self.check_hw_unknown("Ports", method, span),
        }
    }

    fn check_sysregs_static(&mut self, method: &str, args: &[CallArg], span: Span) {
        if sysroot::target::active_target().arch != sysroot::target::Arch::Aarch64 {
            self.diags.push(
                Diagnostic::new(Code::E108, "`SysRegs` is only available on aarch64 targets")
                    .with_span(self.span(span)),
            );
            return;
        }
        match method {
            "read" => {
                self.check_hw_arity("SysRegs", method, args, 1, span);
            }
            "write" => {
                self.check_hw_arity("SysRegs", method, args, 2, span);
            }
            _ => self.check_hw_unknown("SysRegs", method, span),
        }
    }

    fn check_msrs_static(&mut self, method: &str, args: &[CallArg], span: Span) {
        if sysroot::target::active_target().arch != sysroot::target::Arch::X86_64 {
            self.diags.push(
                Diagnostic::new(Code::E108, "`Msrs` is only available on x86_64 targets")
                    .with_span(self.span(span)),
            );
            return;
        }
        match method {
            "read" => {
                self.check_hw_arity("Msrs", method, args, 1, span);
            }
            "write" => {
                self.check_hw_arity("Msrs", method, args, 2, span);
            }
            _ => self.check_hw_unknown("Msrs", method, span),
        }
    }

    fn check_cpuid_static(&mut self, method: &str, args: &[CallArg], span: Span) {
        if sysroot::target::active_target().arch != sysroot::target::Arch::X86_64 {
            self.diags.push(
                Diagnostic::new(Code::E108, "`Cpuid` is only available on x86_64 targets")
                    .with_span(self.span(span)),
            );
            return;
        }
        match method {
            "eax" | "ebx" | "ecx" | "edx" => {
                self.check_hw_arity("Cpuid", method, args, 2, span);
            }
            _ => self.check_hw_unknown("Cpuid", method, span),
        }
    }

    fn check_paging_static(&mut self, method: &str, args: &[CallArg], span: Span) {
        if sysroot::target::active_target().arch != sysroot::target::Arch::X86_64 {
            self.diags.push(
                Diagnostic::new(Code::E108, "`Paging` is only available on x86_64 targets")
                    .with_span(self.span(span)),
            );
            return;
        }
        match method {
            "cr3Read" => {
                self.check_hw_arity("Paging", method, args, 0, span);
            }
            "cr3Write" | "invlpg" => {
                self.check_hw_arity("Paging", method, args, 1, span);
            }
            _ => self.check_hw_unknown("Paging", method, span),
        }
    }

    fn check_cache_static(&mut self, method: &str, args: &[CallArg], span: Span) {
        if sysroot::target::active_target().arch != sysroot::target::Arch::Aarch64 {
            self.diags.push(
                Diagnostic::new(Code::E108, "`Cache` is only available on aarch64 targets")
                    .with_span(self.span(span)),
            );
            return;
        }
        match method {
            "dcCvac" | "icIvau" => {
                self.check_hw_arity("Cache", method, args, 1, span);
            }
            _ => self.check_hw_unknown("Cache", method, span),
        }
    }

    fn check_asm_catalog_static(&mut self, catalog: &str, method: &str, args: &[CallArg], span: Span) {
        let (required, label) = match catalog {
            "X86Asm" => (sysroot::target::Arch::X86_64, "x86_64"),
            "A64Asm" => (sysroot::target::Arch::Aarch64, "aarch64"),
            _ => return,
        };
        if sysroot::target::active_target().arch != required {
            self.diags.push(
                Diagnostic::new(Code::E108, format!("`{catalog}` is only available on {label} targets"))
                    .with_span(self.span(span)),
            );
            return;
        }
        if method == "mem" {
            if !(3..=4).contains(&args.len()) {
                self.diags.push(
                    Diagnostic::new(Code::E108, format!("`{catalog}.mem` takes 3 or 4 args"))
                        .with_span(self.span(span)),
                );
            }
            return;
        }
        if method == "read" {
            self.check_hw_arity(catalog, method, args, 1, span);
            return;
        }
        if method == "sym" {
            self.check_hw_arity(catalog, method, args, 1, span);
            return;
        }
        let Some(info) = crate::asm_names::ASM_CATALOGS
            .iter()
            .find(|c| c.catalog == catalog)
        else {
            self.check_hw_unknown(catalog, method, span);
            return;
        };
        let mut arities: Vec<usize> = info
            .methods
            .iter()
            .filter(|m| m.name == method)
            .map(|m| m.kinds.len())
            .collect();
        if arities.is_empty() {
            self.check_hw_unknown(catalog, method, span);
            return;
        }
        arities.sort_unstable();
        arities.dedup();
        if !arities.contains(&args.len()) {
            let takes = arities
                .iter()
                .map(|n| n.to_string())
                .collect::<Vec<_>>()
                .join(" or ");
            self.diags.push(
                Diagnostic::new(Code::E108, format!("`{catalog}.{method}` takes {takes} args"))
                    .with_span(self.span(span)),
            );
        }
    }

    fn check_x86asm_static(&mut self, method: &str, args: &[CallArg], span: Span) {
        self.check_asm_catalog_static("X86Asm", method, args, span);
    }

    fn check_a64asm_static(&mut self, method: &str, args: &[CallArg], span: Span) {
        self.check_asm_catalog_static("A64Asm", method, args, span);
    }

    fn deprecated_diag(&mut self, display: &str, msg: &str, span: Span) {
        let message = if msg.is_empty() {
            format!("`{display}` is deprecated")
        } else {
            format!("`{display}` is deprecated: {msg}")
        };
        self.diags.push(
            Diagnostic::new(Code::W207, message).with_span(self.span(span)),
        );
    }

    fn check_deprecated_fn(&mut self, name: &str, span: Span) {
        if let Some(msg) = self.deprecated_fns.get(name).cloned() {
            self.deprecated_diag(name, &msg, span);
        }
    }

    fn check_deprecated_type(&mut self, name: &str, span: Span) {
        let short = crate::prelude::short_name(name);
        let msg = self
            .deprecated_types
            .get(name)
            .cloned()
            .or_else(|| self.deprecated_types.get(short).cloned());
        if let Some(msg) = msg {
            self.deprecated_diag(short, &msg, span);
        }
    }

    fn check_deprecated_member(&mut self, ty: &str, member: &str, span: Span) {
        let key = format!("{ty}.{member}");
        let msg = self
            .deprecated_methods
            .get(&key)
            .cloned()
            .or_else(|| self.deprecated_fields.get(&key).cloned());
        if let Some(msg) = msg {
            self.deprecated_diag(&key, &msg, span);
        }
    }

    fn check_deprecated_member_ref(&mut self, base: &Expr, member: &str, span: Span) {
        if let Some(ty) = self.member_receiver_ty(base) {
            let short = crate::prelude::short_name(&ty);
            self.check_deprecated_member(short, member, span);
            return;
        }
        if let Expr::Ident(root) = base {
            if !self.shadowed_local(root) {
                let short = crate::prelude::short_name(root);
                self.check_deprecated_member(short, member, span);
            }
        }
    }

    fn check_must_use_call(&mut self, callee: &Expr, span: Span) {
        let display = match callee {
            Expr::Ident(n) => {
                if self.shadowed_local(n) || !self.must_use_fns.contains(&**n) {
                    return;
                }
                n.to_string()
            }
            Expr::Member { base, field } => {
                let ty = match &base.node {
                    Expr::Ident(root) if !self.shadowed_local(root) => {
                        crate::prelude::short_name(root).to_string()
                    }
                    _ => match self.member_receiver_ty(&base.node) {
                        Some(t) => crate::prelude::short_name(&t).to_string(),
                        None => return,
                    },
                };
                let key = format!("{ty}.{field}");
                if !self.must_use_methods.contains(&key) && !self.must_use_fns.contains(key.as_str()) {
                    return;
                }
                key
            }
            _ => return,
        };
        self.diags.push(
            Diagnostic::new(
                Code::W208,
                format!("result of `{display}` is unused; `{display}` is marked #[MustUse]"),
            )
            .with_span(self.span(span))
            .with_hint("assign, return, or otherwise use the result"),
        );
    }

    fn check_closure_arg(&mut self, base: &str, method: &str, args: &[CallArg], span: Span, expect_bool: bool) {
        let _ = span;
        match &args[0].value.node {
            Expr::Closure { params, ret, body, .. } => {
                if params.len() != 1 {
                    self.diags.push(
                        Diagnostic::new(
                            Code::E108,
                            format!("`{base}.{method}` needs a one-parameter closure"),
                        )
                        .with_span(self.span(args[0].value.span)),
                    );
                    return;
                }
                if expect_bool {
                    let ret_ty = ret.as_ref().and_then(|t| ty_name(t).map(Cow::Owned)).or_else(|| match body {
                        FnBody::Block(_) => None,
                        FnBody::Expr(e) => self.infer(&e.node),
                    });
                    if let Some(t) = ret_ty {
                        if canon_ty(&t) != "Bool" {
                            self.diags.push(
                                Diagnostic::new(
                                    Code::E108,
                                    format!("`{base}.{method}` needs a `Bool` callback, got `{t}`"),
                                )
                                .with_span(self.span(args[0].value.span)),
                            );
                        }
                    }
                }
            }
            Expr::Ident(_) => {}
            _ => {
                self.diags.push(
                    Diagnostic::new(Code::E108, format!("`{base}.{method}` needs a closure"))
                        .with_span(self.span(args[0].value.span)),
                );
            }
        }
    }

    fn check_ident_use(&mut self, name: &str, span: Span) {
        if name == "this" || name == "super" {
            if !self.allow_this {
                let span = self.span(span);
                self.diags.push(
                    Diagnostic::new(Code::E108, format!("`{name}` used outside of a class method"))
                        .with_span(span)
                        .with_hint("move it into a method or `init` body"),
                );
            }
            return;
        }
        if !self.shadowed_local(name) {
            self.check_deprecated_fn(name, span);
            if starts_uppercase(name) {
                self.check_deprecated_type(name, span);
            }
        }
        // UpperCamel names are types from the prelude or sibling modules;
        // single-file checks cannot resolve sibling modules, so only
        // lowercase value names are flagged here.
        if starts_uppercase(name) {
            self.use_name(name);
            return;
        }
        if !self.use_name(name) {
            self.err_undefined(name, span);
        }
    }

    fn promise_call_ret(declared: Option<&str>, is_async: bool) -> Option<Cow<'static, str>> {
        if !is_async {
            return declared.map(|t| Cow::Owned(t.to_string()));
        }
        match declared {
            None => Some(Cow::Borrowed("Promise<Int>")),
            Some(t) if crate::prelude::short_name(t) == "Promise" => Some(Cow::Owned(t.to_string())),
            Some(t) => Some(Cow::Owned(format!("Promise<{t}>"))),
        }
    }

    fn member_receiver_ty(&self, e: &Expr) -> Option<Cow<'static, str>> {
        match e {
            Expr::This => self.current_class.clone().map(Cow::Owned),
            Expr::Member { base, field } => {
                let base_ty = self.member_receiver_ty(&base.node)?;
                let short = crate::prelude::short_name(&base_ty);
                self.field_types
                    .get(short)
                    .and_then(|fields| fields.get(&**field))
                    .cloned()
                    .map(Cow::Owned)
            }
            _ => self.infer(e),
        }
    }

    fn infer(&self, e: &Expr) -> Option<Cow<'static, str>> {
        // `infer` recurses through index and member chains on its own, so it
        // shares the walker budget; an unbounded chain must not overflow the
        // stack just because the type of its tail cannot be known.
        let _depth = enter_walk()?;
        match e {
            Expr::Int(_) => Some(Cow::Borrowed("Int")),
            Expr::UInt(_) => Some(Cow::Borrowed("UInt")),
            Expr::Float(_) => Some(Cow::Borrowed("Float")),
            Expr::Bool(_) => Some(Cow::Borrowed("Bool")),
            Expr::Interp(_) => Some(Cow::Borrowed("String")),
            Expr::RegexLit { .. } => Some(Cow::Borrowed("Pattern")),
            Expr::Markup(m) => {
                let Some(callee) = &m.callee else {
                    return Some(Cow::Borrowed("Array"));
                };
                match &callee.node {
                    Expr::Ident(n) => {
                        if self.scopes.iter().rev().any(|s| s.contains_key(&**n)) {
                            None
                        } else if let Some(ret) = self.fn_rets.get(&**n) {
                            Self::promise_call_ret(ret.as_deref(), self.async_fns.contains(&**n))
                        } else {
                            let short = crate::prelude::short_name(n);
                            if let Some(ret) = self.fn_rets.get(short) {
                                Self::promise_call_ret(ret.as_deref(), self.async_fns.contains(short))
                            } else if self.globals.contains(&**n) {
                                Some(Cow::Owned(n.to_string()))
                            } else {
                                None
                            }
                        }
                    }
                    Expr::Member { base, field } => {
                        if let Some(path) = dotted_ident_path(&base.node) {
                            let root = path.rsplit('.').next().unwrap_or(path.as_str());
                            if self.scopes.iter().rev().any(|s| s.contains_key(root)) {
                                return None;
                            }
                            let short = crate::prelude::short_name(root);
                            let qualified = format!("{short}.{field}");
                            if let Some(ret) = self.fn_rets.get(qualified.as_str()) {
                                return Self::promise_call_ret(
                                    ret.as_deref(),
                                    self.async_fns.contains(qualified.as_str()),
                                );
                            }
                        }
                        None
                    }
                    _ => None,
                }
            }
            Expr::Null => None,
            Expr::Array(_) | Expr::Bytes(_) => Some(Cow::Borrowed("Array")),
            Expr::MapLiteral(_) => Some(Cow::Borrowed("Map")),
            Expr::Tuple(_) | Expr::TupleGet { .. } => None,
            Expr::Ident(n) => self.lookup(n).flatten().map(Cow::Owned),
            Expr::Index { base, .. } => self
                .infer(&base.node)
                .as_deref()
                .and_then(array_element)
                .map(Cow::Owned)
                .or_else(|| match &base.node {
                    Expr::Ident(n) => self.lookup_elem(n).map(Cow::Owned),
                    _ => None,
                }),
            Expr::Binary { op, lhs, rhs } => match op {
                BinOp::Eq | BinOp::NotEq | BinOp::Lt | BinOp::LtEq | BinOp::Gt | BinOp::GtEq
                | BinOp::And | BinOp::Or => Some(Cow::Borrowed("Bool")),
                _ => {
                    let l = self.infer(&lhs.node);
                    let r = self.infer(&rhs.node);
                    match (l.as_deref(), r.as_deref()) {
                        (Some("Vec4f"), Some("Vec4f")) => Some(Cow::Borrowed("Vec4f")),
                        (Some("Vec4i"), Some("Vec4i")) => Some(Cow::Borrowed("Vec4i")),
                        (Some("Float32"), Some("Float32")) => Some(Cow::Borrowed("Float32")),
                        (Some("FastFloat32"), Some("FastFloat32")) => {
                            Some(Cow::Borrowed("FastFloat32"))
                        }
                        (Some("Float32"), Some("Float")) if matches!(rhs.node, Expr::Float(_)) => {
                            Some(Cow::Borrowed("Float32"))
                        }
                        (Some("Float"), Some("Float32")) if matches!(lhs.node, Expr::Float(_)) => {
                            Some(Cow::Borrowed("Float32"))
                        }
                        (Some("Float32"), Some("Int")) | (Some("Int"), Some("Float32")) => {
                            Some(Cow::Borrowed("Float32"))
                        }
                        (Some("Float"), _) | (_, Some("Float")) => Some(Cow::Borrowed("Float")),
                        (Some("Int"), Some("Int")) => Some(Cow::Borrowed("Int")),
                        _ => None,
                    }
                }
            },
            Expr::Unary { op, rhs } => match op {
                UnOp::Not => Some(Cow::Borrowed("Bool")),
                UnOp::BitNot => self.infer(&rhs.node),
                UnOp::Neg => self.infer(&rhs.node),
                UnOp::PreInc | UnOp::PreDec => self.infer(&rhs.node),
                UnOp::AddrOf => None,
                UnOp::Deref => None,
            },
            Expr::Postfix { expr, .. } => self.infer(&expr.node),
            Expr::Ternary { then, .. } => self.infer(&then.node),
            Expr::Coalesce { rhs, .. } => self.infer(&rhs.node),
            Expr::OptChain { .. } | Expr::OptCall { .. } => None,
            Expr::Call { callee, trailing, .. } => {
                if trailing.is_some() {
                    return None;
                }
                match &callee.node {
                    Expr::Ident(n) => {
                        if &**n == "typeOf" {
                            return Some(Cow::Borrowed("String"));
                        }
                        if matches!(&**n, "sizeof" | "alignof" | "offsetof") {
                            return Some(Cow::Borrowed("Int"));
                        }
                        // A local/parameter callee shadows any top-level fn of the same
                        // name: fn_rets describes the top-level fn, so consulting it here
                        // attributes its return type to the local (e.g. invokeAny's `f`
                        // param picking up a user's fn f). Local types are not tracked
                        // for fn values, so the call type stays unknown.
                        if self.scopes.iter().rev().any(|s| s.contains_key(&**n)) {
                            return None;
                        }
                        if self.runtime_any.contains(&**n) {
                            return None;
                        }
                        if let Some(ret) = self.fn_rets.get(&**n) {
                            return Self::promise_call_ret(ret.as_deref(), self.async_fns.contains(&**n));
                        }
                        if self.globals.contains(&**n) {
                            return Some(Cow::Owned(n.to_string()));
                        }
                        match crate::prelude::short_name(n) {
                            "Int" => Some(Cow::Borrowed("Int")),
                            "Float" | "Float64" => Some(Cow::Borrowed("Float")),
                            "Float32" => Some(Cow::Borrowed("Float32")),
                            "FastFloat" | "FastFloat64" => Some(Cow::Borrowed("FastFloat")),
                            "FastFloat32" => Some(Cow::Borrowed("FastFloat32")),
                            "Bool" => Some(Cow::Borrowed("Bool")),
                            "String" => Some(Cow::Borrowed("String")),
                            _ => None,
                        }
                    }
                    Expr::Member { base, field } => {
                        if matches!(&**field, "enabled" | "register")
                            && dotted_ident_path(&base.node)
                                .is_some_and(|p| p.rsplit('.').next() == Some("Interrupts"))
                        {
                            return Some(Cow::Borrowed("Bool"));
                        }
                        if let Some(path) = dotted_ident_path(&base.node) {
                            let root = path.rsplit('.').next().unwrap_or(path.as_str());
                            if matches!(
                                (root, &**field),
                                ("Msrs", "read")
                                    | ("Cpuid", "eax")
                                    | ("Cpuid", "ebx")
                                    | ("Cpuid", "ecx")
                                    | ("Cpuid", "edx")
                                    | ("Paging", "cr3Read")
                                    | ("Asm", "rdtsc")
                                    | ("X86Asm", "read")
                                    | ("A64Asm", "read")
                            ) {
                                return Some(Cow::Borrowed("Int"));
                            }
                            if matches!(
                                (root, &**field),
                                ("Msrs", "write")
                                    | ("Paging", "cr3Write")
                                    | ("Paging", "invlpg")
                                    | ("Cache", "dcCvac")
                                    | ("Cache", "icIvau")
                                    | ("Asm", "dsb")
                                    | ("Asm", "dmb")
                                    | ("Asm", "isb")
                            ) {
                                return Some(Cow::Borrowed("Void"));
                            }
                        }
                        if let Some(base_ty) = self.infer(&base.node) {
                            if let Some((_, _, ret)) = builtin_method_sig(&base_ty, field) {
                                return ret;
                            }
                            if &**field == "wait" {
                                if let Some(inner) = promise_inner(&base_ty) {
                                    return Some(Cow::Owned(format!("Result<{inner}, String>")));
                                }
                            }
                        }
                        if let Expr::Ident(root) = &base.node {
                            let short = crate::prelude::short_name(root);
                            let qualified = format!("{short}.{field}");
                            if let Some(ret) = self.fn_rets.get(qualified.as_str()) {
                                return Self::promise_call_ret(ret.as_deref(), self.async_fns.contains(qualified.as_str()));
                            }
                            if let Some(ret) = self.fn_rets.get(&**field) {
                                return Self::promise_call_ret(ret.as_deref(), self.async_fns.contains(&**field));
                            }
                            if self
                                .async_methods
                                .get(short)
                                .is_some_and(|m| m.contains(&**field))
                            {
                                return Self::promise_call_ret(None, true);
                            }
                        }
                        None
                    }
                    _ => None,
                }
            }
            Expr::Cast { ty, .. } => ty_name(ty).map(Cow::Owned),
            Expr::Is { .. } => Some(Cow::Borrowed("Bool")),
            Expr::New { target, .. } => {
                Some(Cow::Owned(crate::prelude::short_name(target).to_string()))
            }
            Expr::Await(inner) => self.infer(&inner.node).and_then(|t| promise_inner(&t).map(Cow::Owned)),
            _ => None,
        }
    }

    fn assignable(&self, target_ty: &str, val_ty: &str) -> bool {
        if canon_ty(target_ty) == "Any" {
            return true;
        }
        let target = canon_ty(target_ty);
        let val = canon_ty(val_ty);
        if target == val {
            return true;
        }
        if unsigned_width(&target).is_some()
            && unsigned_width(&val).is_some()
            && canonical_unsigned(&target) == canonical_unsigned(&val)
        {
            return true;
        }
        if target == "Float" && val == "Int" {
            return true;
        }
        if target == "Float32" && (val == "Int" || val == "Float") {
            return true;
        }
        let target_short = crate::prelude::short_name(&target);
        let val_short = crate::prelude::short_name(&val);
        if target_short == val_short {
            return true;
        }
        self.conforms
            .get(val_short)
            .is_some_and(|v| v.iter().any(|i| &**i == target_short))
            || self
                .variants
                .get(val_short)
                .is_some_and(|e| &**e == target_short)
            || self.union_accepts(&target, &val)
    }

    fn union_accepts(&self, target: &str, val: &str) -> bool {
        let target_short = crate::prelude::short_name(target);
        if let Some(members) = self.union_members.get(target_short) {
            return members.iter().any(|m| {
                canon_ty(m) == val
                    || crate::prelude::short_name(m) == crate::prelude::short_name(val)
                    || (crate::prelude::short_name(m) == "Float"
                        && crate::prelude::short_name(val) == "Int")
            });
        }
        if target.contains(" | ") {
            return target.split(" | ").any(|m| {
                let m = m.trim();
                canon_ty(m) == val
                    || crate::prelude::short_name(m) == crate::prelude::short_name(val)
                    || (crate::prelude::short_name(m) == "Float"
                        && crate::prelude::short_name(val) == "Int")
            });
        }
        false
    }

    fn check_unsigned_literal(&mut self, target_ty: &str, value: &Spanned<Expr>) -> bool {
        let Some(width) = unsigned_width(target_ty) else {
            return false;
        };
        let max = if width == 64 { u64::MAX } else { (1u64 << width) - 1 };
        let out_of_range = match &value.node {
            Expr::Int(v) => *v < 0 || (*v as u64) > max,
            Expr::UInt(v) => *v > max,
            _ => return false,
        };
        if out_of_range {
            let shown = crate::prelude::short_name(target_ty);
            self.diags.push(
                Diagnostic::new(Code::E306, format!("integer literal out of range for `{shown}`"))
                    .with_span(self.span(value.span))
                    .with_hint(format!("the range is 0..{max}")),
            );
        }
        true
    }

    pub(super) fn check_target_feature_attrs(&mut self, attrs: &[Attr]) {
        let arch = sysroot::target::active_target().arch;
        let allowlist = target_feature_allowlist(arch);
        for attr in attrs {
            if &*attr.name != "TargetFeature" {
                continue;
            }
            if attr.args.is_empty() {
                self.diags.push(
                    Diagnostic::new(Code::E108, "`#[TargetFeature]` needs at least one feature name")
                        .with_span(self.span(attr.span)),
                );
                continue;
            }
            for arg in &attr.args {
                match str_literal_value(&arg.node) {
                    Some(feature) => {
                        if !allowlist.contains(&feature.as_str()) {
                            self.diags.push(
                                Diagnostic::new(
                                    Code::E108,
                                    format!("unknown target feature `{feature}` for {arch}"),
                                )
                                .with_span(self.span(arg.span)),
                            );
                        }
                    }
                    None => {
                        self.diags.push(
                            Diagnostic::new(
                                Code::E108,
                                "`#[TargetFeature]` arguments must be string literals",
                            )
                            .with_span(self.span(arg.span)),
                        );
                    }
                }
            }
        }
    }

    pub(super) fn check_rootasm_attrs_non_fn(&mut self, attrs: &[Attr]) {
        self.in_rootasm = false;
        let has_rootasm = attrs.iter().any(|a| &*a.name == "RootASM");
        for attr in attrs {
            if &*attr.name == "RootASM" {
                self.diags.push(
                    Diagnostic::new(Code::E108, "`#[RootASM]` is only allowed on functions")
                        .with_span(self.span(attr.span)),
                );
            } else if matches!(&*attr.name, "Section" | "Align" | "Export") && !has_rootasm {
                self.diags.push(
                    Diagnostic::new(
                        Code::E108,
                        format!("`#[{}]` requires `#[RootASM]`", attr.name),
                    )
                    .with_span(self.span(attr.span)),
                );
            }
        }
    }

    fn check_rootasm_section(&mut self, attr: &Attr) {
        if attr.args.len() != 1 {
            self.diags.push(
                Diagnostic::new(Code::E108, "`#[Section]` takes exactly one argument")
                    .with_span(self.span(attr.span)),
            );
            return;
        }
        let arg = &attr.args[0];
        match str_literal_value(&arg.node) {
            Some(name) => {
                if !(name.starts_with(".text") || name.starts_with(".rodata") || name.starts_with(".data")) {
                    self.diags.push(
                        Diagnostic::new(
                            Code::E108,
                            "section name must start with `.text`, `.rodata`, or `.data`",
                        )
                        .with_span(self.span(arg.span)),
                    );
                }
            }
            None => {
                self.diags.push(
                    Diagnostic::new(Code::E108, "`#[Section]` argument must be a string literal")
                        .with_span(self.span(arg.span)),
                );
            }
        }
    }

    fn check_rootasm_align(&mut self, attr: &Attr) {
        if attr.args.len() != 1 {
            self.diags.push(
                Diagnostic::new(Code::E108, "`#[Align]` takes exactly one argument")
                    .with_span(self.span(attr.span)),
            );
            return;
        }
        let arg = &attr.args[0];
        match int_literal_value(&arg.node) {
            Some(v) => {
                if !(1..=4096).contains(&v) || v & (v - 1) != 0 {
                    self.diags.push(
                        Diagnostic::new(
                            Code::E108,
                            "`#[Align]` must be a power of two between 1 and 4096",
                        )
                        .with_span(self.span(arg.span)),
                    );
                }
            }
            None => {
                self.diags.push(
                    Diagnostic::new(Code::E108, "`#[Align]` argument must be an integer literal")
                        .with_span(self.span(arg.span)),
                );
            }
        }
    }

    fn check_rootasm_export(&mut self, attr: &Attr) {
        if attr.args.len() > 1 {
            self.diags.push(
                Diagnostic::new(Code::E108, "`#[Export]` takes zero or one argument")
                    .with_span(self.span(attr.span)),
            );
            return;
        }
        if attr.args.is_empty() {
            return;
        }
        let arg = &attr.args[0];
        match str_literal_value(&arg.node) {
            Some(name) => {
                let valid = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                    && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
                if !valid {
                    self.diags.push(
                        Diagnostic::new(
                            Code::E108,
                            format!("`#[Export]` name `{name}` is not a valid identifier"),
                        )
                        .with_span(self.span(arg.span)),
                    );
                }
            }
            None => {
                self.diags.push(
                    Diagnostic::new(Code::E108, "`#[Export]` argument must be a string literal")
                        .with_span(self.span(arg.span)),
                );
            }
        }
    }

    fn rootasm_terminator_diag(&mut self, member: Option<String>, span: Span) {
        if !matches!(
            member.as_deref(),
            Some("ret" | "iretq" | "sysret" | "eret" | "jmp")
        ) {
            self.diags.push(
                Diagnostic::new(
                    Code::E108,
                    "`#[RootASM]` function must end with a terminator instruction such as `ret`, `iretq`, or `jmp`",
                )
                .with_span(self.span(span)),
            );
        }
    }

    pub(super) fn check_rootasm_attrs(&mut self, f: &FnDecl, span: Span) {
        let rootasm: Vec<&Attr> = f.attrs.iter().filter(|a| &*a.name == "RootASM").collect();
        self.in_rootasm = !rootasm.is_empty();
        if rootasm.is_empty() {
            for attr in &f.attrs {
                if matches!(&*attr.name, "Section" | "Align" | "Export") {
                    self.diags.push(
                        Diagnostic::new(
                            Code::E108,
                            format!("`#[{}]` requires `#[RootASM]`", attr.name),
                        )
                        .with_span(self.span(attr.span)),
                    );
                }
            }
            return;
        }
        for attr in &rootasm {
            if !attr.args.is_empty() {
                self.diags.push(
                    Diagnostic::new(Code::E108, "`#[RootASM]` takes no arguments")
                        .with_span(self.span(attr.span)),
                );
            }
        }
        if !f.is_unsafe {
            self.diags.push(
                Diagnostic::new(
                    Code::E108,
                    "`#[RootASM]` function must be declared `unsafe`",
                )
                .with_span(self.span(rootasm[0].span)),
            );
        }
        if let Some(attr) = f.attrs.iter().find(|a| &*a.name == "TargetFeature") {
            self.diags.push(
                Diagnostic::new(
                    Code::E108,
                    "`#[RootASM]` cannot be combined with `#[TargetFeature]`",
                )
                .with_span(self.span(attr.span)),
            );
        }
        for attr in &f.attrs {
            match &*attr.name {
                "Section" => self.check_rootasm_section(attr),
                "Align" => self.check_rootasm_align(attr),
                "Export" => self.check_rootasm_export(attr),
                _ => {}
            }
        }
        match &f.body {
            FnBody::Block(block) => {
                if block.stmts.is_empty() {
                    self.diags.push(
                        Diagnostic::new(
                            Code::E108,
                            "`#[RootASM]` body may only contain asm instruction calls",
                        )
                        .with_span(self.span(span)),
                    );
                    return;
                }
                let mut all_allowed = true;
                for stmt in &block.stmts {
                    let allowed =
                        matches!(&stmt.node, Stmt::Expr(e) if rootasm_call_allowed(&e.node));
                    if !allowed {
                        all_allowed = false;
                        self.diags.push(
                            Diagnostic::new(
                                Code::E108,
                                "`#[RootASM]` body may only contain asm instruction calls",
                            )
                            .with_span(self.span(stmt.span)),
                        );
                    }
                }
                let mut terminator_stmt = block.stmts.last();
                for stmt in block.stmts.iter().rev() {
                    let is_label = matches!(&stmt.node, Stmt::Expr(e)
                        if rootasm_callee(&e.node).is_some_and(|(root, _, member_form)| !member_form && root == "label"));
                    if !is_label {
                        terminator_stmt = Some(stmt);
                        break;
                    }
                }
                if all_allowed && let Some(last) = terminator_stmt {
                    let member = match &last.node {
                        Stmt::Expr(e) => rootasm_callee(&e.node).map(|(_, m, _)| m),
                        _ => None,
                    };
                    self.rootasm_terminator_diag(member, last.span);
                }
            }
            FnBody::Expr(e) => {
                if rootasm_call_allowed(&e.node) {
                    let member = rootasm_callee(&e.node).map(|(_, m, _)| m);
                    self.rootasm_terminator_diag(member, e.span);
                } else {
                    self.diags.push(
                        Diagnostic::new(
                            Code::E108,
                            "`#[RootASM]` body may only contain asm instruction calls",
                        )
                        .with_span(self.span(e.span)),
                    );
                }
            }
        }
    }

    fn global_allocator_member_diag(&mut self, class: &str, member: &str, span: Span) {
        let want = if member == "alloc" {
            format!("`#[GlobalAllocator]` class `{class}` must declare `static fn alloc(size: Int, align: Int): Int`")
        } else {
            format!("`#[GlobalAllocator]` class `{class}` must declare `static fn free(ptr: Int, size: Int, align: Int): Void`")
        };
        self.diags.push(Diagnostic::new(Code::E108, want).with_span(self.span(span)));
    }

    fn global_allocator_check_member(&mut self, module: &Module, class: &str, members: &[Spanned<ClassMember>], want: &str, params: &[&str], ret: &str, attr_span: Span) {
        let lifted = format!("{class}.{want}");
        let mut found: Vec<(&FnDecl, Span, bool)> = Vec::new();
        for m in members {
            if let ClassMember::Method(f) = &m.node {
                if &*f.name == want {
                    found.push((f, m.span, true));
                }
            }
        }
        if found.is_empty() {
            for decl in module.decls.iter() {
                let Decl::Fn(f) = &decl.node else {
                    continue;
                };
                if &*f.name == lifted.as_str() {
                    found.push((f, decl.span, false));
                }
            }
        }
        if found.is_empty() {
            self.global_allocator_member_diag(class, want, attr_span);
            return;
        }
        if found.len() > 1 {
            self.diags.push(
                Diagnostic::new(Code::E108, format!("`#[GlobalAllocator]` class `{class}` declares `{want}` more than once"))
                    .with_span(self.span(found[1].1)),
            );
            return;
        }
        let (f, span, in_class) = found[0];
        let sig_ok = (!in_class || f.is_static)
            && !f.is_async
            && !f.throws
            && f.type_params.is_empty()
            && f.params.len() == params.len()
            && f.params.iter().zip(params.iter()).all(|(p, want_ty)| {
                p.default.is_none()
                    && p.ty.as_ref().and_then(ty_name).map(|t| crate::prelude::short_name(&t).to_string()) == Some(want_ty.to_string())
            })
            && (f.ret.as_ref().and_then(ty_name).map(|t| crate::prelude::short_name(&t).to_string()) == Some(ret.to_string())
                || (ret == "Void" && f.ret.is_none()));
        if in_class && !f.is_static {
            self.diags.push(
                Diagnostic::new(Code::E108, format!("`#[GlobalAllocator]` class `{class}` method `{want}` must be static"))
                    .with_span(self.span(span)),
            );
        } else if !sig_ok {
            self.global_allocator_member_diag(class, want, span);
        }
    }

    pub(super) fn check_global_allocator(&mut self, module: &Module) {
        let mut first: Option<(String, Span)> = None;
        let mut non_class = |this: &mut Self, attrs: &[Attr]| {
            for attr in attrs {
                if &*attr.name == "GlobalAllocator" {
                    this.diags.push(
                        Diagnostic::new(Code::E108, "`#[GlobalAllocator]` is only allowed on classes")
                            .with_span(this.span(attr.span)),
                    );
                }
            }
        };
        for decl in module.decls.iter() {
            match &decl.node {
                Decl::Class { name, type_params, members, attrs, .. } => {
                    for attr in attrs {
                        if &*attr.name != "GlobalAllocator" {
                            continue;
                        }
                        if !attr.args.is_empty() {
                            self.diags.push(
                                Diagnostic::new(Code::E108, "`#[GlobalAllocator]` takes no arguments")
                                    .with_span(self.span(attr.span)),
                            );
                        }
                        if let Some((first_name, _)) = &first {
                            self.diags.push(
                                Diagnostic::new(Code::E108, format!("only one `#[GlobalAllocator]` class is allowed per program; `{name}` is a second one after `{first_name}`"))
                                    .with_span(self.span(attr.span)),
                            );
                            continue;
                        }
                        first = Some((name.to_string(), attr.span));
                        if !type_params.is_empty() {
                            self.diags.push(
                                Diagnostic::new(Code::E108, format!("`#[GlobalAllocator]` class `{name}` cannot be generic"))
                                    .with_span(self.span(attr.span)),
                            );
                            continue;
                        }
                        self.global_allocator_check_member(module, &name, members, "alloc", &["Int", "Int"], "Int", attr.span);
                        self.global_allocator_check_member(module, &name, members, "free", &["Int", "Int", "Int"], "Void", attr.span);
                    }
                    for m in members {
                        match &m.node {
                            ClassMember::Method(f) => non_class(self, &f.attrs),
                            ClassMember::Field(fd) => non_class(self, &fd.attrs),
                            _ => {}
                        }
                    }
                }
                Decl::Struct { attrs, members, .. } => {
                    non_class(self, &attrs[..]);
                    for m in members {
                        match &m.node {
                            ClassMember::Method(f) => non_class(self, &f.attrs),
                            ClassMember::Field(fd) => non_class(self, &fd.attrs),
                            _ => {}
                        }
                    }
                }
                Decl::Record { attrs, .. } | Decl::Enum { attrs, .. } => non_class(self, &attrs[..]),
                Decl::Fn(f) => non_class(self, &f.attrs),
                Decl::Trait { members, .. } | Decl::Interface { members, .. } | Decl::Extension { members, .. } => {
                    for m in members {
                        match &m.node {
                            ClassMember::Method(f) => non_class(self, &f.attrs),
                            ClassMember::Field(fd) => non_class(self, &fd.attrs),
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
    }

    pub(super) fn check_panic_handler(&mut self, module: &Module) {
        let mut first: Option<(String, Span)> = None;
        let mut non_fn = |this: &mut Self, attrs: &[Attr]| {
            for attr in attrs {
                if &*attr.name == "PanicHandler" {
                    this.diags.push(
                        Diagnostic::new(Code::E108, "`#[PanicHandler]` is only allowed on functions")
                            .with_span(this.span(attr.span)),
                    );
                }
            }
        };
        for decl in module.decls.iter() {
            match &decl.node {
                Decl::Fn(f) => {
                    for attr in &f.attrs {
                        if &*attr.name != "PanicHandler" {
                            continue;
                        }
                        if !attr.args.is_empty() {
                            self.diags.push(
                                Diagnostic::new(Code::E108, "`#[PanicHandler]` takes no arguments")
                                    .with_span(self.span(attr.span)),
                            );
                        }
                        if f.name.contains('.') {
                            self.diags.push(
                                Diagnostic::new(Code::E108, "`#[PanicHandler]` is only allowed on functions")
                                    .with_span(self.span(attr.span)),
                            );
                            continue;
                        }
                        if let Some((first_name, _)) = &first {
                            self.diags.push(
                                Diagnostic::new(Code::E108, format!("only one `#[PanicHandler]` function is allowed per program; `{}` is a second one after `{first_name}`", f.name))
                                    .with_span(self.span(attr.span)),
                            );
                            continue;
                        }
                        first = Some((f.name.to_string(), attr.span));
                        let sig_ok = !f.is_async
                            && !f.throws
                            && !f.is_macro
                            && f.type_params.is_empty()
                            && f.params.len() == 1
                            && f.params.iter().all(|p| {
                                p.default.is_none()
                                    && p.ty.as_ref().and_then(ty_name).map(|t| crate::prelude::short_name(&t).to_string()) == Some("String".to_string())
                            })
                            && (f.ret.as_ref().and_then(ty_name).map(|t| crate::prelude::short_name(&t).to_string()) == Some("Void".to_string())
                                || f.ret.is_none());
                        if !sig_ok {
                            self.diags.push(
                                Diagnostic::new(Code::E108, format!("`#[PanicHandler]` function `{}` must declare `fn {}(msg: String): Void`", f.name, f.name))
                                    .with_span(self.span(attr.span)),
                            );
                        }
                    }
                }
                Decl::Class { attrs, members, .. } => {
                    non_fn(self, attrs);
                    for m in members {
                        match &m.node {
                            ClassMember::Method(f) => non_fn(self, &f.attrs),
                            ClassMember::Field(fd) => non_fn(self, &fd.attrs),
                            _ => {}
                        }
                    }
                }
                Decl::Struct { attrs, members, .. } => {
                    non_fn(self, &attrs[..]);
                    for m in members {
                        match &m.node {
                            ClassMember::Method(f) => non_fn(self, &f.attrs),
                            ClassMember::Field(fd) => non_fn(self, &fd.attrs),
                            _ => {}
                        }
                    }
                }
                Decl::Record { attrs, .. } | Decl::Enum { attrs, .. } => non_fn(self, &attrs[..]),
                Decl::Trait { members, .. } | Decl::Interface { members, .. } | Decl::Extension { members, .. } => {
                    for m in members {
                        match &m.node {
                            ClassMember::Method(f) => non_fn(self, &f.attrs),
                            ClassMember::Field(fd) => non_fn(self, &fd.attrs),
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn check_regex_literal(&mut self, value: &Spanned<Expr>) {
        let Expr::Interp(parts) = &value.node else {
            return;
        };
        let mut text = String::new();
        for part in parts {
            match part {
                InterpPart::Text(t) => text.push_str(t),
                InterpPart::Expr(_) => return,
            }
        }
        if let Err(e) = regex_syntax::Parser::new().parse(&text) {
            self.diags.push(
                Diagnostic::new(Code::E125, format!("invalid regex: {e}"))
                    .with_span(self.span(value.span)),
            );
        }
    }

    fn err_assign_mismatch(&mut self, name: &str, target_ty: &str, val_ty: &str, span: Span) {
        let target_show = canon_ty(target_ty);
        let val_show = canon_ty(val_ty);
        self.diags.push(
            Diagnostic::new(
                Code::E205,
                format!(
                    "type mismatch: cannot assign value of type `{val_show}` to variable `{name}` of type `{target_show}`"
                ),
            )
            .with_span(self.span(span))
            .with_hint(format!("expected `{target_show}`, found `{val_show}`")),
        );
    }

    fn check_return(&mut self, expected: &Option<String>, value: &Spanned<Expr>, got_ty: Option<Cow<'static, str>>) {        let exp = match expected {
            Some(e) if e != "Void" => canon_ty(e),
            _ => return,
        };
        let Some(g) = got_ty else {
            return;
        };
        let got = canon_ty(&g);
        if got == exp {
            return;
        }
        if self.check_unsigned_literal(&exp, value) {
            return;
        }
        if exp == "Float" && got == "Int" {
            return;
        }
        if matches!(exp.as_ref(), "Float32") && got == "Int" {
            return;
        }
        if matches!(exp.as_ref(), "Float32") && got == "Float" {
            return;
        }
        let got_short = crate::prelude::short_name(&got);
        let exp_short = crate::prelude::short_name(&exp);
        if got_short != exp_short
            && self
                .conforms
                .get(got_short)
                .is_some_and(|v| v.iter().any(|i| &**i == exp_short))
        {
            return;
        }
        if self
            .variants
            .get(got_short)
            .is_some_and(|e| &**e == exp_short)
        {
            return;
        }
        if self.union_accepts(&exp, &got) {
            return;
        }
        self.diags.push(
            Diagnostic::new(
                Code::E304,
                format!("type mismatch in return statement: expected `{exp}`, got `{got}`"),
            )
            .with_span(self.span(value.span))
            .with_hint("return a value matching the declared return type"),
        );
    }

    fn check_markup(&mut self, m: &MarkupExpr, callee_span: Span) {
        fn tag_parts(e: &Expr) -> Option<(String, String, String)> {
            fn go(e: &Expr, parts: &mut Vec<String>) -> bool {
                match e {
                    Expr::Ident(n) => {
                        parts.push(n.to_string());
                        true
                    }
                    Expr::Member { base, field } => {
                        go(&base.node, parts) && {
                            parts.push(field.to_string());
                            true
                        }
                    }
                    _ => false,
                }
            }
            let mut parts = Vec::new();
            if go(e, &mut parts) && !parts.is_empty() {
                let root = parts.first().unwrap().clone();
                let last = parts.last().unwrap().clone();
                Some((parts.join("."), last, root))
            } else {
                None
            }
        }
        let (texts, elems): (Vec<&MarkupChild>, Vec<&MarkupChild>) = (
            m.children
                .iter()
                .filter(|c| matches!(c, MarkupChild::Text { .. }))
                .collect(),
            m.children
                .iter()
                .filter(|c| !matches!(c, MarkupChild::Text { .. }))
                .collect(),
        );
        let Some(callee) = &m.callee else {
            for child in &m.children {
                match child {
                    MarkupChild::Text { span, .. } => {
                        self.diags.push(
                            Diagnostic::new(
                                Code::E108,
                                "text content in a fragment has no `text` parameter; wrap it in <Text>...</Text>",
                            )
                            .with_span(self.span(*span)),
                        );
                    }
                    MarkupChild::Expr(x) | MarkupChild::Element(x) => self.walk_expr(x),
                }
            }
            return;
        };
        let Some((full, short, root)) = tag_parts(&callee.node) else {
            for attr in &m.attrs {
                if let Some(v) = &attr.value {
                    self.walk_expr(v);
                }
            }
            for child in &elems {
                match child {
                    MarkupChild::Expr(x) | MarkupChild::Element(x) => self.walk_expr(x),
                    MarkupChild::Text { .. } => {}
                }
            }
            return;
        };
        let shadowed = self.shadowed_local(&root);
        let params: Option<Vec<(Arc<str>, Option<String>)>> = if shadowed {
            None
        } else {
            self.fn_params
                .get(full.as_str())
                .or_else(|| self.fn_params.get(short.as_str()))
                .cloned()
        };
        let is_class = !shadowed
            && (self.classes.contains(full.as_str()) || self.classes.contains(short.as_str()));
        let known_elsewhere = !shadowed
            && (self.globals.contains(full.as_str())
                || self.globals.contains(short.as_str())
                || self.globals.contains(root.as_str()));
        if shadowed {
            self.diags.push(
                Diagnostic::new(
                    Code::E108,
                    format!("markup tag `<{short}>` is shadowed by a local named `{root}`; tags must be declared or imported functions"),
                )
                .with_span(self.span(callee_span)),
            );
        } else if is_class {
            self.diags.push(
                Diagnostic::new(
                    Code::E108,
                    format!("`{short}` is a class; markup tags must be functions (use `new {short}(...)` to construct it)"),
                )
                .with_span(self.span(callee_span)),
            );
        } else if params.is_none() && !known_elsewhere {
            self.diags.push(
                Diagnostic::new(
                    Code::E108,
                    format!("unknown markup tag `<{short}>`; declare or import a function named `{short}`"),
                )
                .with_span(self.span(callee_span))
                .with_hint(format!("add `fn {short}(...)` in this file or `import {{ {short} }} from \"...\"`")),
            );
        }
        for attr in &m.attrs {
            if let Some(v) = &attr.value {
                let hint = params.as_ref().and_then(|ps| {
                    ps.iter()
                        .find(|(n, _)| &**n == &*attr.name)
                        .and_then(|(_, t)| t.clone())
                });
                self.walk_with_hint(hint, v);
            }
        }
        let children_hint = params.as_ref().and_then(|ps| {
            ps.iter()
                .find(|(n, _)| &**n == "children")
                .and_then(|(_, t)| t.clone())
        });
        let elem_hint = children_hint
            .as_deref()
            .and_then(array_element)
            .map(|s| s.to_string());
        for child in &elems {
            match child {
                MarkupChild::Element(x) => self.walk_with_hint(elem_hint.clone(), x),
                MarkupChild::Expr(x) => self.walk_with_hint(children_hint.clone(), x),
                MarkupChild::Text { .. } => {}
            }
        }
        let Some(params) = params else {
            return;
        };
        let valid: Vec<&str> = params.iter().map(|(n, _)| &**n).collect();
        let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for attr in &m.attrs {
            if !seen.insert(attr.name.to_string()) {
                self.diags.push(
                    Diagnostic::new(
                        Code::E108,
                        format!("duplicate attribute `{}` on `<{short}>`", attr.name),
                    )
                    .with_span(self.span(attr.name_span)),
                );
            } else if !params.iter().any(|(n, _)| n == &attr.name) {
                self.diags.push(
                    Diagnostic::new(
                        Code::E108,
                        format!(
                            "unknown attribute `{}` on `<{short}>`; valid attributes are: {}",
                            attr.name,
                            valid.join(", ")
                        ),
                    )
                    .with_span(self.span(attr.name_span)),
                );
            }
        }
        if !texts.is_empty() {
            if let MarkupChild::Text { span: text_span, .. } = texts[0] {
                let text_span = *text_span;
                if m.attrs.iter().any(|a| &*a.name == "text") {
                    self.diags.push(
                        Diagnostic::new(
                            Code::E108,
                            format!("`text` on `<{short}>` is already set by an attribute; remove the text content or the attribute"),
                        )
                        .with_span(self.span(text_span)),
                    );
                } else if !params.iter().any(|(n, _)| &**n == "text") {
                    self.diags.push(
                        Diagnostic::new(
                            Code::E108,
                            format!("`<{short}>` has no `text` parameter; wrap the text in <Text>...</Text> or add a `text` parameter"),
                        )
                        .with_span(self.span(text_span)),
                    );
                } else if let Some((_, Some(tt))) = params.iter().find(|(n, _)| &**n == "text") {
                    let tshort = crate::prelude::short_name(tt);
                    if !matches!(tshort, "String" | "Char" | "Any") {
                        self.diags.push(
                            Diagnostic::new(
                                Code::E108,
                                format!("`text` parameter of `<{short}>` is `{tshort}`, not `String`"),
                            )
                            .with_span(self.span(text_span)),
                        );
                    }
                }
                if texts.len() > 1 {
                    if let MarkupChild::Text { span: second, .. } = texts[1] {
                        self.diags.push(
                            Diagnostic::new(
                                Code::E108,
                                format!("duplicate text content in `<{short}>`; wrap a <Text> element around interrupting content"),
                            )
                            .with_span(self.span(*second)),
                        );
                    }
                }
                if !elems.is_empty() {
                    self.diags.push(
                        Diagnostic::new(
                            Code::E108,
                            format!("text content cannot be mixed with element or expression children in `<{short}>`; wrap the text in <Text>...</Text>"),
                        )
                        .with_span(self.span(text_span)),
                    );
                }
            }
        }
        if !elems.is_empty() && !params.iter().any(|(n, _)| &**n == "children") {
            let child_span = match &elems[0] {
                MarkupChild::Element(e) => e.span,
                MarkupChild::Expr(e) => e.span,
                MarkupChild::Text { span, .. } => *span,
            };
            self.diags.push(
                Diagnostic::new(
                    Code::E108,
                    format!("`<{short}>` has no `children` parameter and cannot contain elements; add a trailing `children` parameter or remove the children"),
                )
                .with_span(self.span(child_span)),
            );
        }
    }

    fn check_spread(&mut self, it: &ArrayElem) {
        let is_array = self
            .infer(&it.expr.node)
            .as_deref()
            .map(|t| t.rsplit('.').next().unwrap_or(t).split('<').next().unwrap_or("") == "Array")
            .unwrap_or(false);
        if !is_array {
            self.diags.push(
                Diagnostic::new(Code::E108, "spread `...` needs an Array value")
                    .with_span(self.span(it.expr.span)),
            );
        }
    }

    fn check_incdec_target(&mut self, target: &Expr, span: Span, what: &str) {
        match target {
            Expr::Ident(n) => {
                if self.binding_mutable(n) == Some(false) || self.consts.contains(&**n) {
                    self.diags.push(
                        Diagnostic::new(Code::E108, format!("cannot mutate `const` variable `{n}` with `{what}`"))
                            .with_span(self.span(span))
                            .with_hint("declare it with `let` to allow reassignment"),
                    );
                }
            }
            Expr::Member { .. } | Expr::Index { .. } => {}
            Expr::Unary { op, .. } if matches!(op, UnOp::Deref) => {}
            _ => {
                self.diags.push(
                    Diagnostic::new(Code::E108, format!("invalid target for {what} operator"))
                        .with_span(self.span(span)),
                );
            }
        }
    }

    fn walk_expr_typed(&mut self, e: &Spanned<Expr>) -> Option<Cow<'static, str>> {
        let ty = self.infer(&e.node);
        self.walk_expr(e);
        ty
    }

    fn walk_expr_typed_hint(&mut self, e: &Spanned<Expr>, hint: Option<String>) -> Option<Cow<'static, str>> {
        let ty = self.infer(&e.node);
        self.walk_with_hint(hint, e);
        ty
    }

    pub(super) fn walk_expr(&mut self, e: &Spanned<Expr>) {
        let Some(_depth) = enter_walk() else {
            self.diags.push(
                Diagnostic::new(Code::E108, "expression nesting is too deep")
                    .with_span(self.span(e.span)),
            );
            return;
        };
        match &e.node {
            Expr::Ident(n) => {
                if &**n == "Some" || &**n == "None" {
                    if !self.deny_removed_value(n, e.span) {
                        self.check_ident_use(n, e.span);
                    }
                    return;
                }
                self.check_ident_use(n, e.span)
            }            Expr::This => self.check_ident_use("this", e.span),
            Expr::Super => self.check_ident_use("super", e.span),
            Expr::Bool(_) | Expr::Null | Expr::Int(_) | Expr::UInt(_) | Expr::Float(_) => {}
            Expr::RegexLit { pattern, span, .. } => {
                if let Err(e) = regex_syntax::Parser::new().parse(pattern) {
                    self.diags.push(
                        Diagnostic::new(Code::E125, format!("invalid regex: {e}"))
                            .with_span(self.span(*span)),
                    );
                }
            }
            Expr::Markup(m) => {
                let callee_span = m.callee.as_ref().map_or(e.span, |c| c.span);
                self.check_markup(m, callee_span);
            }
            Expr::Interp(parts) => {
                for p in parts {
                    if let InterpPart::Expr(inner) = p {
                        self.walk_expr(inner);
                    }
                }
            }
            Expr::Bytes(_) => {}
            Expr::Array(items) => {
                let elem_hint = self
                    .enum_hint
                    .as_deref()
                    .and_then(array_element)
                    .or_else(|| {
                        items
                            .iter()
                            .find(|it| !it.spread)
                            .and_then(|it| self.infer(&it.expr.node))
                            .map(|c| c.into_owned())
                    });
                for it in items {
                    if it.spread {
                        self.check_spread(it);
                        self.walk_with_hint(None, &it.expr);
                    } else {
                        self.walk_with_hint(elem_hint.clone(), &it.expr);
                    }
                }
            }
            Expr::Tuple(items) => {
                for it in items {
                    self.walk_expr(it);
                }
            }
            Expr::TupleGet { base, .. } => self.walk_expr(base),
            Expr::Record(fields) => {
                for e in fields {
                    self.walk_expr(e.value());
                }
            }
            Expr::MapLiteral(entries) => {
                for e in entries {
                    self.walk_expr(e.value());
                }
            }
            Expr::Binary { op, lhs, rhs } => {
                if matches!(op, BinOp::Eq | BinOp::NotEq) {
                    let lt = self.infer(&lhs.node).map(|c| c.into_owned());
                    let rt = self.infer(&rhs.node).map(|c| c.into_owned());
                    self.walk_with_hint(rt, lhs);
                    self.walk_with_hint(lt, rhs);
                } else {
                    self.walk_with_hint(None, lhs);
                    self.walk_with_hint(None, rhs);
                }
            }
            Expr::Unary { op, rhs } => {
                self.walk_expr(rhs);
                if matches!(op, UnOp::PreInc | UnOp::PreDec) {
                    self.check_incdec_target(&rhs.node, rhs.span, "increment");
                }
            }
            Expr::Postfix { expr, .. } => {
                self.walk_expr(expr);
                self.check_incdec_target(&expr.node, expr.span, "increment");
            }
            Expr::Ternary { cond, then, otherwise } => {
                self.walk_with_hint(None, cond);
                let branch = self
                    .enum_hint
                    .clone()
                    .or_else(|| self.infer(&then.node).map(|c| c.into_owned()))
                    .or_else(|| self.infer(&otherwise.node).map(|c| c.into_owned()));
                self.walk_with_hint(branch.clone(), then);
                self.walk_with_hint(branch, otherwise);
            }
            Expr::Range { lo, hi, .. } => {
                self.walk_expr(lo);
                self.walk_expr(hi);
            }
            Expr::Call { callee, args, trailing, .. } => {
                if let Expr::ImplicitMember(path) = &callee.node {
                    let cspan = callee.span;
                    self.check_implicit_member(path, cspan);
                    let hints = match (self.enum_hint.as_deref(), path.last()) {
                        (Some(exp), Some(vname)) => {
                            Some(self.variant_payload_hints(exp, vname, args.len()))
                        }
                        _ => None,
                    };
                    match hints {
                        Some(hints) => {
                            for (a, h) in args.iter().zip(hints) {
                                self.walk_with_hint(h, &a.value);
                            }
                        }
                        None => {
                            for a in args.iter() {
                                self.walk_with_hint(None, &a.value);
                            }
                        }
                    }
                    if let Some(b) = trailing {
                        self.walk_block(b);
                    }
                    return;
                }
                let mut params: Option<Vec<Option<String>>> = None;
                match &callee.node {
                    Expr::Ident(n) => {
                        if &**n == "print" && !self.shadowed_local(n) && !self.globals.contains(&**n) {
                            self.diags.push(
                                Diagnostic::new(
                                    Code::E108,
                                    "`print` is not a function; use the `print!` macro",
                                )
                                .with_span(self.span(callee.span))
                                .with_hint("write `print!(...)`; use `println!` when you need a newline"),
                            );
                            for a in args {
                                self.walk_expr(&a.value);
                            }
                            if let Some(b) = trailing {
                                self.walk_block(b);
                            }
                            return;
                        }
                        if &**n == "Some" || &**n == "None" {
                            self.deny_removed_value(n, callee.span);
                        }
                        if starts_uppercase(n) {
                            self.use_name(n);
                        } else if matches!(&**n, "mem" | "read" | "sym")
                            && !self.shadowed_local(n)
                            && !self.globals.contains(&**n)
                        {
                        } else if !self.use_name(n) {
                            self.err_undefined(n, callee.span);
                        }
                        if !self.shadowed_local(n) {
                            self.check_deprecated_fn(n, callee.span);
                            if starts_uppercase(n) {
                                self.check_deprecated_type(n, callee.span);
                            }
                        }
                        if self.classes.contains(&**n) && !self.structs.contains(&**n) && !self.shadowed_local(n) {
                            let short = crate::prelude::short_name(n);
                            let primitive_stub = n.starts_with("std.prelude.")
                                && matches!(
                                    short,
                                    "Int" | "Float" | "Float64" | "Float32" | "FastFloat"
                                        | "FastFloat64" | "FastFloat32" | "Bool" | "String"
                                        | "Char" | "Array" | "GenRef"
                                );
                            if !primitive_stub {
                                self.diags.push(
                                    Diagnostic::new(Code::E204, format!("class `{n}` cannot be invoked without `new`"))
                                        .with_span(self.span(callee.span))
                                        .with_hint(format!("use `new {n}(...)` to instantiate it")),
                                );
                            }
                        }
                        if trailing.is_none() && !self.shadowed_local(n) && !self.classes.contains(&**n) {
                            self.check_fn_arity(n, args, e.span, trailing.is_some());
                        }
                        if !self.shadowed_local(n) {
                            params = self
                                .fn_params
                                .get(&**n)
                                .map(|p| Self::arg_hints(p, args));
                        }
                    }
                    Expr::Member { base, field } => {
                        if &**field == "poll" {
                            self.diags.push(
                                Diagnostic::new(Code::E111, "'poll()' is an internal runtime intrinsic and cannot be invoked directly. Use 'await' or 'promise.wait()' instead.")
                                    .with_span(self.span(callee.span)),
                            );
                            return;
                        }
                        if let Expr::Ident(root) = &base.node {
                            if self.deny_removed_value(root, base.span) {
                                for a in args {
                                    self.walk_expr(&a.value);
                                }
                                if let Some(b) = trailing {
                                    self.walk_block(b);
                                }
                                return;
                            }
                        }
                        if is_removed_poll_base(&base.node) && !self.shadowed("Poll") {
                            self.diags.push(
                                Diagnostic::new(Code::E303, "unresolved identifier `Poll`")
                                    .with_span(self.span(base.span))
                                    .with_hint("`Poll` was removed; use `Promise`"),
                            );
                            return;
                        }
                        self.walk_expr(base);
                        if let Expr::Ident(root) = &base.node {
                            if &**root == "Float"
                                || root.ends_with(".Float")
                                || &**root == "Float64"
                                || root.ends_with(".Float64")
                                || &**root == "Float32"
                                || root.ends_with(".Float32")
                                || &**root == "FastFloat"
                                || &**root == "FastFloat32"
                            {
                                self.check_float_static(field, args, callee.span);
                            }
                            if &**root == "CPU" || root.ends_with(".CPU") {
                                self.check_cpu_static(field, args, callee.span);
                            }
                            if &**root == "Interrupts" || root.ends_with(".Interrupts") {
                                self.check_interrupts_static(field, args, callee.span);
                            }
                            if &**root == "Asm" || root.ends_with(".Asm") {
                                self.check_asm_static(field, args, callee.span);
                            }
                            if &**root == "Ports" || root.ends_with(".Ports") {
                                self.check_ports_static(field, args, callee.span);
                            }
                            if &**root == "SysRegs" || root.ends_with(".SysRegs") {
                                self.check_sysregs_static(field, args, callee.span);
                            }
                            if &**root == "Msrs" || root.ends_with(".Msrs") {
                                self.check_msrs_static(field, args, callee.span);
                            }
                            if &**root == "Cpuid" || root.ends_with(".Cpuid") {
                                self.check_cpuid_static(field, args, callee.span);
                            }
                            if &**root == "Paging" || root.ends_with(".Paging") {
                                self.check_paging_static(field, args, callee.span);
                            }
                            if &**root == "Cache" || root.ends_with(".Cache") {
                                self.check_cache_static(field, args, callee.span);
                            }
                            if &**root == "X86Asm" || root.ends_with(".X86Asm") {
                                self.check_x86asm_static(field, args, callee.span);
                            }
                            if &**root == "A64Asm" || root.ends_with(".A64Asm") {
                                self.check_a64asm_static(field, args, callee.span);
                            }
                            if crate::prelude::short_name(root) == "Pattern"
                                && matches!(&**field, "compile" | "tryCompile")
                                && !self.shadowed_local(root)
                                && let Some(first) = args.first()
                            {
                                self.check_regex_literal(&first.value);
                            }
                        }
                        if matches!(&base.node, Expr::Member { .. })
                            && let Some(path) = dotted_ident_path(&base.node)
                        {
                            match path.rsplit('.').next().unwrap_or(path.as_str()) {
                                "Interrupts" => {
                                    self.check_interrupts_static(field, args, callee.span)
                                }
                                "Asm" => self.check_asm_static(field, args, callee.span),
                                "Ports" => self.check_ports_static(field, args, callee.span),
                                "SysRegs" => {
                                    self.check_sysregs_static(field, args, callee.span)
                                }
                                "Msrs" => self.check_msrs_static(field, args, callee.span),
                                "Cpuid" => self.check_cpuid_static(field, args, callee.span),
                                "Paging" => self.check_paging_static(field, args, callee.span),
                                "Cache" => self.check_cache_static(field, args, callee.span),
                                "X86Asm" => self.check_x86asm_static(field, args, callee.span),
                                "A64Asm" => self.check_a64asm_static(field, args, callee.span),
                                _ => {}
                            }
                        }
                        self.check_deprecated_member_ref(&base.node, field, callee.span);
                        if let Some(base_ty) = self.member_receiver_ty(&base.node) {
                            let short = crate::prelude::short_name(&base_ty);
                            if short == "String"
                                || short == "Array"
                                || short == "Option"
                                || short == "Result"
                                || short == "Float"
                                || short == "Float64"
                                || short == "Float32"
                                || short == "FastFloat"
                                || short == "FastFloat64"
                                || short == "FastFloat32"
                            {
                                if !self.used_prelude.contains(short) {
                                    self.used_prelude.insert(Arc::from(short));
                                }
                                self.check_builtin_method(&base_ty, field, args, callee.span);
                            } else {
                                self.check_class_method(&base_ty, field, args, callee.span, trailing.is_some());
                                params = self.method_or_ext_hints(short, field, args);
                            }
                        } else if let Expr::Ident(root) = &base.node {
                            let short = crate::prelude::short_name(root);
                            if self.classes.contains(&**root)
                                || self.classes.contains(short)
                                || self.globals.contains(&**root)
                            {
                                let q = format!("{short}.{field}");
                                let is_static = self
                                    .statics
                                    .get(short)
                                    .is_some_and(|m| m.contains(&**field));
                                if is_static || self.fn_arity.contains_key(q.as_str()) {
                                    if !self.shadowed_local(root) {
                                        self.check_fn_arity(&q, args, e.span, trailing.is_some());
                                    }
                                    params = self
                                        .method_params
                                        .get(short)
                                        .and_then(|m| m.get(&**field))
                                        .map(|p| Self::arg_hints(p, args))
                                        .or_else(|| {
                                            self.fn_params
                                                .get(q.as_str())
                                                .map(|p| Self::arg_hints(p, args))
                                        });
                                } else if self.method_arity(short, field).is_some()
                                    || self.ext_arity(short, field).is_some()
                                {
                                    if !self.shadowed_local(root) {
                                        self.diags.push(
                                            Diagnostic::new(
                                                Code::E108,
                                                format!("`{q}` is an instance method and cannot be called on the type"),
                                            )
                                            .with_span(self.span(e.span))
                                            .with_hint(format!("call it on an instance, e.g. `new {short}(..).{field}(..)`")),
                                        );
                                    }
                                    params = self.method_or_ext_hints(short, field, args);
                                }
                            }
                        }
                    }
                    _other => self.walk_expr(callee),
                }
                self.walk_args_with(params, args);
                if let Some(b) = trailing {
                    self.walk_block(b);
                }
            }
            Expr::New { target, args, .. } => {
                if crate::prelude::short_name(target) == "Option" {
                    self.deny_removed_value(target, e.span);
                }
                if !self.shadowed_local(target) {
                    self.check_catalog_stub_new(target, e.span);
                }
                if starts_uppercase(target) {
                    self.use_name(target);
                }
                if !self.shadowed_local(target) {
                    self.check_deprecated_type(target, e.span);
                }
                self.check_ctor_arity(target, args, e.span);
                let short = crate::prelude::short_name(target);
                self.walk_args_with(
                    self.ctor_params
                        .get(&**target)
                        .or_else(|| self.ctor_params.get(short))
                        .map(|p| Self::arg_hints(p, args)),
                    args,
                );
            }
            Expr::Index { base, index } => {
                self.walk_expr(base);
                self.walk_expr(index);
                if matches!(&index.node, Expr::Range { .. }) {
                    let is_sliceable = self
                        .infer(&base.node)
                        .as_deref()
                        .map(|t| {
                            let short = crate::prelude::short_name(t);
                            short == "Array" || short == "String"
                        })
                        .unwrap_or(true);
                    if !is_sliceable {
                        self.diags.push(
                            Diagnostic::new(Code::E108, "range index needs an Array or String target")
                                .with_span(self.span(index.span)),
                        );
                    }
                }
            }
            Expr::Member { base, field } => {
                if let Expr::Ident(root) = &base.node {
                    if self.deny_removed_value(root, base.span) {
                        return;
                    }
                }
                if is_removed_poll_base(&base.node) && !self.shadowed("Poll") {
                    self.diags.push(
                        Diagnostic::new(Code::E303, "unresolved identifier `Poll`")
                            .with_span(self.span(base.span))
                            .with_hint("`Poll` was removed; use `Promise`"),
                    );
                    return;
                }
                self.walk_expr(base);
                self.check_deprecated_member_ref(&base.node, field, e.span);
                if &**field == "length" || &**field == "len" {
                    if let Some(base_ty) = self.infer(&base.node) {
                        let short = crate::prelude::short_name(&base_ty);
                        if short == "String" || short == "Array" {
                            if !self.used_prelude.contains(short) {
                                self.used_prelude.insert(Arc::from(short));
                            }
                        }
                    }
                }
            }
            Expr::Coalesce { lhs, rhs } => {
                self.walk_with_hint(None, lhs);
                let hint = self
                    .infer(&lhs.node)
                    .map(|c| c.trim_end_matches('?').to_string());
                self.walk_with_hint(hint, rhs);
            }
            Expr::OptChain { base, field } => {
                self.walk_expr(base);
                self.check_deprecated_member_ref(&base.node, field, e.span);
            }
            Expr::OptCall { base, field, args } => {
                if &**field == "poll" {
                    self.diags.push(
                        Diagnostic::new(Code::E111, "'poll()' is an internal runtime intrinsic and cannot be invoked directly. Use 'await' or 'promise.wait()' instead.")
                            .with_span(self.span(e.span)),
                    );
                    return;
                }
                self.walk_expr(base);
                self.check_deprecated_member_ref(&base.node, field, e.span);
                let mut oparams: Option<Vec<Option<String>>> = None;
                if let Some(base_ty) = self.member_receiver_ty(&base.node) {
                    let short = crate::prelude::short_name(&base_ty);
                    if short == "String" || short == "Array" {
                        self.check_builtin_method(&base_ty, field, args, e.span);
                    } else {
                        self.check_class_method(&base_ty, field, args, e.span, false);
                        oparams = self.method_or_ext_hints(short, field, args);
                    }
                }
                self.walk_args_with(oparams, args);
            }
            Expr::Cast { ty, expr } => {
                self.note_ty(ty);
                self.deny_removed_ty(ty, e.span);
                let hint = ty_name(ty);
                self.walk_with_hint(hint, expr);
            }
            Expr::Is { base, target } => {
                self.note_ty(target);
                self.deny_removed_ty(target, e.span);
                self.walk_expr(base);
            }
            Expr::ImplicitMember(path) => self.check_implicit_member(path, e.span),
            Expr::Macro { args, .. } => {
                for a in args {
                    self.walk_expr(a);
                }
            }
            Expr::Closure { decay, is_async, params, ret, body, .. } => {
                let outer_this = self.allow_this;
                let outer_exp = self.expected.take();
                let outer_hint = self.enum_hint.take();
                self.enum_hint = None;
                if *decay {
                    self.allow_this = true;
                }
                for p in params.iter() {
                    if let Some(t) = p.ty.as_ref() {
                        self.deny_removed_ty(t, e.span);
                    }
                }
                if let Some(t) = ret.as_deref() {
                    self.deny_removed_ty(t, e.span);
                }
                self.expected = body_return_type(ret.as_deref(), *is_async);
                self.scopes.push(BTreeMap::new());
                for p in params {
                    self.declare(p.name.clone(), p.ty.as_ref().and_then(ty_name), true);
                    self.declare_elem(&p.name, p.ty.as_ref().and_then(array_elem));
                }
                match body {
                    FnBody::Block(b) => self.walk_block(b),
                    FnBody::Expr(inner) => {
                        let got = self.walk_expr_typed_hint(inner, self.expected.clone());
                        let exp = self.expected.take();
                        self.check_return(&exp, inner, got);
                        self.expected = exp;
                    }
                }
                self.scopes.pop();
                self.allow_this = outer_this;
                self.expected = outer_exp;
                self.enum_hint = outer_hint;
            }
            Expr::UnsafeBlock(b) => self.walk_block(b),
            Expr::Await(inner) | Expr::Propagate(inner) => self.walk_expr(inner),
            Expr::Switch { scrutinee, cases, default } => {
                self.walk_expr(scrutinee);
                let scrut_ty = self.infer(&scrutinee.node);
                for c in cases {
                    let mut binds = Vec::new();
                    self.pattern_binds(&c.pattern, scrut_ty.as_deref(), &mut binds);
                    if let Pattern::Is(t) = &c.pattern {
                        if let Expr::Ident(n) = &scrutinee.node {
                            binds.push((n.clone(), short_ty_name(t)));
                        }
                    }
                    self.scopes.push(BTreeMap::new());
                    for (n, ty) in binds {
                        self.declare(n, ty, true);
                    }
                    if let Some(g) = &c.guard {
                        self.walk_expr(g);
                    }
                    match &c.body {
                        crate::ast::SwitchExprBody::Expr(e) => self.walk_expr(e),
                        crate::ast::SwitchExprBody::Block(b) => self.walk_block(b),
                    }
                    self.scopes.pop();
                }
                if let Some(d) = default {
                    match d {
                        crate::ast::SwitchExprBody::Expr(e) => self.walk_expr(e),
                        crate::ast::SwitchExprBody::Block(b) => self.walk_block(b),
                    }
                }
            }
        }
    }

    fn pattern_binds(&mut self, pat: &Pattern, scrutinee_ty: Option<&str>, out: &mut Vec<(Arc<str>, Option<String>)>) {
        match pat {
            Pattern::Enum { path, args } => {
                let mut payloads: Vec<Option<String>> = Vec::new();
                if let Some(vname) = path.last() {
                    let qual = if path.len() > 1 { Some(&path[path.len() - 2]) } else { None };
                    let scrut_short = scrutinee_ty.map(|t| {
                        crate::prelude::short_name(t.rsplit("::").next().unwrap_or(t))
                    });
                    let unknown_owner = qual.is_none() && scrut_short.is_none();
                    let mut matched_scrutinee = false;
                    let mut matched_variant = false;
                    'decls: for decl in self.module.decls.iter() {
                        if matched_scrutinee {
                            break;
                        }
                        if let Decl::Enum { name, members, type_params, .. } = &decl.node {
                            if let Some(q) = qual {
                                if crate::prelude::short_name(&**name) != &**q {
                                    continue;
                                }
                            } else if let Some(short) = &scrut_short {
                                if crate::prelude::short_name(&**name) != *short {
                                    continue;
                                }
                            }
                            for m in members {
                                if &m.name == vname {
                                    if unknown_owner && matched_variant {
                                        payloads.clear();
                                        break 'decls;
                                    }
                                    matched_variant = true;
                                    payloads = m.payload.iter().map(|t| {
                                        let n = ty_name(t);
                                        match n {
                                            Some(s) if type_params.iter().any(|p| &**p == s.as_str()) => None,
                                            other => other,
                                        }
                                    }).collect();
                                    matched_scrutinee = qual.is_none() && scrut_short.is_some();
                                    if unknown_owner {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
                for (i, a) in args.iter().enumerate() {
                    match a {
                        Pattern::Literal(e) => {
                            if let Expr::Ident(n) = &e.node {
                                out.push((n.clone(), payloads.get_mut(i).map(std::mem::take).flatten()));
                            }
                        }
                        nested => {
                            let payload_ty = payloads.get(i).and_then(|o| o.as_deref());
                            self.pattern_binds(nested, payload_ty, out);
                        }
                    }
                }
            }
            Pattern::Literal(e) => {
                if let Expr::Ident(_) = &e.node {
                } else {
                    self.pattern_uses(pat, &[]);
                }
            }
            Pattern::Range { lo, hi, .. } => {
                self.walk_expr(lo);
                self.walk_expr(hi);
            }
            Pattern::Is(_) | Pattern::Wildcard => {}
        }
    }

    fn pattern_uses(&mut self, pat: &Pattern, bound: &[Arc<str>]) {
        match pat {
            Pattern::Literal(e) => {
                if let Expr::Ident(n) = &e.node {
                    if !bound.iter().any(|b| &**b == &**n) {
                        self.walk_expr(e);
                    }
                } else {
                    self.walk_expr(e);
                }
            }
            Pattern::Range { lo, hi, .. } => {
                self.walk_expr(lo);
                self.walk_expr(hi);
            }
            Pattern::Enum { args, .. } => {
                for a in args {
                    self.pattern_uses(a, bound);
                }
            }
            Pattern::Is(_) | Pattern::Wildcard => {}
        }
    }

    pub(super) fn walk_block(&mut self, b: &Block) {
        self.scopes.push(BTreeMap::new());
        for st in &b.stmts {
            self.walk_stmt(&st.node, st.span);
        }
        self.scopes.pop();
    }

    fn begin_fn(&mut self, params: &[Param], ret: &Option<Type>, allow_this: bool, is_async: bool, sig_span: Span) -> (bool, Option<String>) {
        let outer = self.allow_this;
        let outer_exp = self.expected.take();
        self.allow_this = allow_this;
        for p in params {
            if let Some(t) = p.ty.as_ref() {
                self.note_ty(t);
                self.deny_removed_ty(t, p.span);
            }
        }
        if let Some(t) = ret.as_ref() {
            self.note_ty(t);
            self.deny_removed_ty(t, sig_span);
        }
        self.expected = body_return_type(ret.as_ref(), is_async);
        self.scopes.push(BTreeMap::new());
        for p in params {
            self.declare(p.name.clone(), p.ty.as_ref().and_then(ty_name), true);
            self.declare_elem(&p.name, p.ty.as_ref().and_then(array_elem));
        }
        (outer, outer_exp)
    }

    fn end_fn(&mut self, outer: bool, outer_exp: Option<String>) {
        self.scopes.pop();
        self.allow_this = outer;
        self.expected = outer_exp;
    }

    pub(super) fn walk_block_body(&mut self, params: &[Param], ret: &Option<Type>, block: &Block, allow_this: bool, is_async: bool, sig_span: Span) {
        let (outer, outer_exp) = self.begin_fn(params, ret, allow_this, is_async, sig_span);
        self.walk_block(block);
        self.end_fn(outer, outer_exp);
    }

    pub(super) fn walk_fn_body(&mut self, params: &[Param], ret: &Option<Type>, body: &FnBody, allow_this: bool, is_async: bool, sig_span: Span) {
        let (outer, outer_exp) = self.begin_fn(params, ret, allow_this, is_async, sig_span);
        match body {
            FnBody::Block(b) => self.walk_block(b),
            FnBody::Expr(e) => {
                let got = self.walk_expr_typed_hint(e, self.expected.clone());
                let exp = self.expected.take();
                self.check_return(&exp, e, got);
                self.expected = exp;
            }
        }
        self.end_fn(outer, outer_exp);
    }

    fn walk_stmt(&mut self, s: &Stmt, span: Span) {
        let outer_span = self.stmt_span;
        if span.start != 0 || span.end != 0 {
            self.stmt_span = span;
        }
        self.walk_stmt_inner(s);
        self.stmt_span = outer_span;
    }

    fn walk_stmt_inner(&mut self, s: &Stmt) {
        match s {
            Stmt::Var { name, ty, value, mutable, is_threadlocal, .. } => {
                if *is_threadlocal && !*mutable {
                    let span = self.stmt_span;
                    self.diags.push(
                        Diagnostic::new(
                            Code::E108,
                            "`threadlocal const` is not supported; threadlocal variables are mutable, use `threadlocal let`",
                        )
                        .with_span(span),
                    );
                }
                if let Some(t) = ty {
                    self.note_ty(t);
                    let span = self.stmt_span;
                    self.deny_removed_ty(t, span);
                    if *is_threadlocal && ty_name(t).as_deref() == Some("Void") {
                        self.diags.push(
                            Diagnostic::new(
                                Code::E108,
                                "`threadlocal let` of void type is not supported",
                            )
                            .with_span(span),
                        );
                    }
                }
                let outer_hint = self.enum_hint.take();
                self.enum_hint = ty.as_ref().and_then(ty_name);
                self.walk_expr(value);
                self.enum_hint = outer_hint;
                let declared = ty.as_ref().and_then(ty_name);
                let value_ty = self.infer(&value.node);
                if let Some(t) = declared.as_ref() {
                    let literal_ok = self.check_unsigned_literal(t, value);
                    if !literal_ok {
                        if let Some(v) = value_ty.as_ref() {
                            if !self.assignable(t, v) {
                                self.err_assign_mismatch(name, t, v, value.span);
                            }
                        }
                    }
                }
                let inferred = declared.or_else(|| value_ty.map(|c| c.into_owned()));
                self.declare(name.clone(), inferred, *mutable);
                self.declare_elem(name, ty.as_ref().and_then(array_elem));
            }
            Stmt::DestructureTuple { names, ty, value, .. } => {
                if let Some(t) = ty {
                    self.note_ty(t);
                    let span = self.stmt_span;
                    self.deny_removed_ty(t, span);
                }
                self.walk_expr(value);
                for n in names {
                    self.declare(n.clone(), None, true);
                }
            }
            Stmt::DestructureRecord { fields, rest, value, .. } => {
                self.walk_expr(value);
                for (_, local) in fields {
                    self.declare(local.clone(), None, true);
                }
                if let Some(r) = rest {
                    self.declare(r.clone(), None, true);
                }
            }
            Stmt::DestructureArray { names, rest, value, .. } => {
                self.walk_expr(value);
                for n in names.iter().chain(rest.iter()) {
                    self.declare(n.clone(), None, true);
                }
            }
            Stmt::Assign { target, value, op, .. } => {
                if matches!(op, AssignOp::Eq) {
                    let hint = self.member_receiver_ty(&target.node).map(|c| c.into_owned());
                    self.walk_with_hint(hint, value);
                } else {
                    self.walk_with_hint(None, value);
                }
                self.walk_expr(target);
                if let Expr::Ident(n) = &target.node {
                    if self.binding_mutable(n) == Some(false) || self.consts.contains(&**n) {
                        self.diags.push(
                            Diagnostic::new(Code::E108, format!("cannot assign to `const` variable `{n}`"))
                                .with_span(self.span(target.span))
                                .with_hint("declare it with `let` to allow reassignment"),
                        );
                        return;
                    }
                    if matches!(op, AssignOp::Eq) {
                        let target_ty = self.lookup(n).flatten();
                        let val_ty = self.infer(&value.node);
                        match (target_ty, val_ty) {
                            (Some(t), Some(_)) if self.check_unsigned_literal(&t, value) => {}
                            (Some(t), Some(v)) => {
                                if !self.assignable(&t, &v) {
                                    self.err_assign_mismatch(n, &t, &v, value.span);
                                }
                            }
                            _ => self.undefine(n),
                        }
                    } else {
                        self.undefine(n);
                    }
                }
            }
            Stmt::Expr(e) => {
                if let Expr::Call { callee, .. } = &e.node {
                    self.check_must_use_call(&callee.node, e.span);
                }
                self.walk_expr(e);
            }
            Stmt::If { cond, then, otherwise } => {
                match cond {
                    IfCond::Expr(e) => {
                        self.walk_expr(e);
                        if let Expr::Is { base, target } = &e.node {
                            if let Expr::Ident(n) = &base.node {
                                self.scopes.push(BTreeMap::new());
                                self.declare(n.clone(), short_ty_name(target), true);
                                self.walk_block(then);
                                self.scopes.pop();
                                if let Some(el) = otherwise {
                                    self.walk_else(el);
                                }
                                return;
                            }
                        }
                    }
                    IfCond::Let { name, value } => {
                        self.walk_expr(value);
                        self.scopes.push(BTreeMap::new());
                        let ty = self.infer(&value.node).map(|c| c.into_owned());
                        self.declare(name.clone(), ty, true);
                        self.walk_block(then);
                        self.scopes.pop();
                        if let Some(el) = otherwise {
                            self.walk_else(el);
                        }
                        return;
                    }
                }
                self.walk_block(then);
                if let Some(el) = otherwise {
                    self.walk_else(el);
                }
            }
            Stmt::For { binding, iter, body } => {
                self.walk_expr(iter);
                self.scopes.push(BTreeMap::new());
                let range_elem = matches!(iter.node, Expr::Range { .. });
                match binding {
                    ForBinding::One(n) => {
                        let ty = range_elem.then(|| "Int".to_string());
                        self.declare(n.clone(), ty, true);
                    }
                    ForBinding::Many(ns) => {
                        for n in ns {
                            self.declare(n.clone(), None, true);
                        }
                    }
                }
                self.walk_block(body);
                self.scopes.pop();
            }
            Stmt::While { cond, body } => {
                self.walk_expr(cond);
                self.walk_block(body);
            }
            Stmt::DoWhile { body, cond } => {
                self.walk_block(body);
                self.walk_expr(cond);
            }
            Stmt::Switch { scrutinee, cases, default } => {
                self.walk_expr(scrutinee);
                let scrut_ty = self.infer(&scrutinee.node);
                for c in cases {
                    let mut binds = Vec::new();
                    self.pattern_binds(&c.pattern, scrut_ty.as_deref(), &mut binds);
                    if let Pattern::Is(t) = &c.pattern {
                        if let Expr::Ident(n) = &scrutinee.node {
                            binds.push((n.clone(), short_ty_name(t)));
                        }
                    }
                    let names: Vec<Arc<str>> = binds.iter().map(|(n, _)| n.clone()).collect();
                    self.scopes.push(BTreeMap::new());
                    for (n, ty) in binds {
                        self.declare(n, ty, true);
                    }
                    self.pattern_uses(&c.pattern, &names);
                    if let Some(g) = &c.guard {
                        self.walk_expr(g);
                    }
                    for st in &c.body {
                        self.walk_stmt(&st.node, st.span);
                    }
                    self.scopes.pop();
                }
                if let Some(stmts) = default {
                    self.scopes.push(BTreeMap::new());
                    for st in stmts {
                        self.walk_stmt(&st.node, st.span);
                    }
                    self.scopes.pop();
                }
            }
            Stmt::Return(opt) => {
                if let Some(e) = opt {
                    let got = self.walk_expr_typed_hint(e, self.expected.clone());
                    let exp = self.expected.take();
                    self.check_return(&exp, e, got);
                    self.expected = exp;
                }
            }
            Stmt::Assert(e) => self.walk_expr(e),
            Stmt::Defer(b) => self.walk_block(b),
            Stmt::Guard { name, value, otherwise } => {
                self.walk_expr(value);
                let ty = self.infer(&value.node).map(|c| c.into_owned());
                self.declare(name.clone(), ty, true);
                self.walk_block(otherwise);
            }
            Stmt::Try { body, catch, finally } => {
                self.walk_block(body);
                if let Some((name, block)) = catch {
                    self.scopes.push(BTreeMap::new());
                    self.declare(name.clone(), None, true);
                    self.walk_block(block);
                    self.scopes.pop();
                }
                if let Some(f) = finally {
                    self.walk_block(f);
                }
            }
            Stmt::Throw(opt) => {
                if let Some(e) = opt {
                    self.walk_expr(e);
                }
            }
            Stmt::UnsafeBlock(b) => self.walk_block(b),
            Stmt::ArenaBlock { arena, body } => {
                self.walk_expr(arena);
                let ty = self.member_receiver_ty(&arena.node);
                let resolved = ty.as_deref().is_some_and(|t| {
                    let short = crate::prelude::short_name(t);
                    self.frame_arena_locals.contains(t)
                        || self.frame_arena_locals.contains(short)
                        || matches!(&arena.node, Expr::New { target, .. } if self.frame_arena_locals.contains(&**target))
                });
                if !resolved {
                    let message = match ty.as_deref() {
                        Some(t) if crate::prelude::short_name(t) == "FrameArena" => {
                            "arena block needs a `FrameArena` from `@std/alloc`, got an unresolved `FrameArena`"
                                .to_string()
                        }
                        Some(t) => format!(
                            "arena block needs a `FrameArena` from `@std/alloc`, got `{}`",
                            crate::prelude::short_name(t)
                        ),
                        None => "arena block needs a `FrameArena` from `@std/alloc`".to_string(),
                    };
                    self.diags.push(
                        Diagnostic::new(Code::E108, message)
                            .with_span(self.span(arena.span))
                            .with_hint(
                                "import { FrameArena } from \"@std/alloc\" and pass a FrameArena: `arena new FrameArena(4096) { ... }`",
                            ),
                    );
                }
                self.walk_block(body);
            }
            Stmt::Slot { body, .. } => self.walk_block(body),
            Stmt::Spread { value, .. } => self.walk_expr(value),
            Stmt::Break | Stmt::Continue | Stmt::Fallthrough | Stmt::Pass | Stmt::Empty => {}
        }
    }

    fn walk_else(&mut self, el: &Else) {
        match el {
            Else::Block(b) => self.walk_block(b),
            Else::If(st) => self.walk_stmt(&st.node, st.span),
        }
    }
}

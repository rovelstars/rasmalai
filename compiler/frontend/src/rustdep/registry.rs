use crate::rustdep::docs::{
    FnSig, RnxTy, RustItem, RustItemKind, TraitDef, TypeShape, item_external_crate,
};
use std::collections::{BTreeMap, BTreeSet};

/// Identity of a public Rust item in the generated bridge workspace. The crate
/// name is the rustdoc crate name of a declared dependency, and the path is the
/// public path inside that crate without the crate segment.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SymbolKey {
    pub crate_name: String,
    pub path: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegisteredType {
    pub key: SymbolKey,
    pub owner_module: String,
    pub rnx_name: String,
    pub canonical_name: String,
    pub rust_path: String,
    pub is_value: bool,
    pub is_enum: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegisteredTrait {
    pub crate_name: String,
    pub name: String,
    pub owner_module: String,
    pub canonical_name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BorrowedType {
    pub name: String,
    pub owner_module: String,
    pub rust_path: String,
    pub is_value: bool,
    pub is_enum: bool,
    pub local_name: String,
}

/// Index of every declared crate's public types and traits. Built before any
/// module is lowered so a sibling reference resolves to the owner's canonical
/// wrapper name instead of a private lookalike in the borrowing module.
#[derive(Clone, Debug, Default)]
pub struct WorkspaceRegistry {
    module_crates: BTreeMap<String, String>,
    types: BTreeMap<SymbolKey, RegisteredType>,
    traits: BTreeMap<(String, String), RegisteredTrait>,
    borrowed: BTreeMap<String, BTreeMap<String, BorrowedType>>,
    preserved_names: BTreeSet<String>,
    value_enums: BTreeSet<(String, String)>,
}

pub fn canonical_tag(crate_name: &str) -> String {
    crate_name
        .split(|c: char| c == '_' || c == '-' || c == '/')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            chars
                .next()
                .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
                .unwrap_or_default()
        })
        .collect()
}

fn rnx_name(name: &str) -> String {
    crate::rustdep::docs::rnx_type_name(name)
}

fn public_segments(item: &RustItem, crate_name: &str) -> Vec<String> {
    if item_external_crate(item).is_none() {
        let source = if item.path.is_empty() {
            &item.rust_def_path
        } else {
            &item.path
        };
        source
            .iter()
            .filter(|part| part.as_str() != crate::rustdep::docs::EXTERNAL_PREFIX)
            .cloned()
            .collect()
    } else {
        item.rust_def_path.iter().skip(2).cloned().collect()
    }
}

impl WorkspaceRegistry {
    pub fn build(
        items: &BTreeMap<String, Vec<RustItem>>,
        traits: &BTreeMap<String, Vec<TraitDef>>,
        module_crates: &BTreeMap<String, String>,
    ) -> Self {
        let mut registry = Self::default();
        for (module, module_items) in items {
            let crate_name = module_crates
                .get(module)
                .cloned()
                .unwrap_or_else(|| module.clone())
                .replace('-', "_");
            registry.module_crates.insert(module.clone(), crate_name.clone());
            for item in module_items.iter().filter(|item| {
                item.reachable
                    && matches!(item.kind, RustItemKind::Struct | RustItemKind::Enum)
            }) {
                let segments = public_segments(item, &crate_name);
                if segments.is_empty() {
                    continue;
                }
                let qualified = item_external_crate(item)
                    .unwrap_or(&crate_name)
                    .replace('-', "_");
                let key = SymbolKey {
                    crate_name: qualified.clone(),
                    path: segments.clone(),
                };
                if registry.types.contains_key(&key) {
                    continue;
                }
                let name = rnx_name(&item.name);
                let canonical = format!("{}{}", canonical_tag(&qualified), name);
                registry.types.insert(
                    key,
                    RegisteredType {
                        key: SymbolKey {
                            crate_name: qualified.clone(),
                            path: segments.clone(),
                        },
                        owner_module: module.clone(),
                        rnx_name: name,
                        canonical_name: canonical,
                        rust_path: format!("crate::{qualified}::{}", segments.join("::")),
                        is_value: matches!(
                            &item.shape,
                            Some(TypeShape::Struct { all_public: true, .. })
                        ),
                        is_enum: matches!(&item.shape, Some(TypeShape::Enum { .. })),
                    },
                );
            }
        }
        for (module, module_traits) in traits {
            let crate_name = registry
                .module_crates
                .get(module)
                .cloned()
                .unwrap_or_else(|| module.clone())
                .replace('-', "_");
            for def in module_traits {
                registry
                    .traits
                    .entry((crate_name.clone(), def.name.clone()))
                    .or_insert(RegisteredTrait {
                        crate_name: crate_name.clone(),
                        name: def.name.clone(),
                        owner_module: module.clone(),
                        canonical_name: format!("{}{}", canonical_tag(&crate_name), def.name),
                    });
            }
        }
        registry
    }

    /// Resolves a named Rust path to the canonical wrapper name of its owner.
    pub fn resolve_named(&self, from_module: &str, path: &[String]) -> Option<&RegisteredType> {
        let (crate_name, tail) = path.split_first()?;
        let key = SymbolKey {
            crate_name: crate_name.clone(),
            path: tail.to_vec(),
        };
        if let Some(found) = self.types.get(&key) {
            return Some(found);
        }
        let _ = from_module;
        let last = tail.last()?;
        let mut candidates: Vec<&RegisteredType> = self
            .types
            .values()
            .filter(|entry| {
                entry.key.path.last().map(String::as_str) == Some(last.as_str())
                    && entry.key.crate_name == *crate_name
            })
            .collect();
        candidates.sort_by(|left, right| left.key.path.cmp(&right.key.path));
        if candidates.len() == 1 {
            return candidates.into_iter().next();
        }
        None
    }

    /// Resolves a short trait name. An ambiguous name is left unresolved so the
    /// caller reports it instead of emitting an adapter for the wrong trait.
    pub fn resolve_trait(&self, trait_name: &str) -> Option<&RegisteredTrait> {
        let mut entries: Vec<&RegisteredTrait> = self
            .traits
            .values()
            .filter(|entry| entry.name == trait_name)
            .collect();
        entries.sort_by(|left, right| left.crate_name.cmp(&right.crate_name));
        if entries.len() == 1 {
            entries.into_iter().next()
        } else {
            None
        }
    }

    pub fn borrowed_externals(&self, module: &str) -> BTreeMap<String, String> {
        self.borrowed
            .get(module)
            .map(|entries| {
                entries
                    .iter()
                    .filter(|(_, info)| !info.is_value)
                    .map(|(name, info)| (name.clone(), info.rust_path.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn preserved_names(&self) -> &BTreeSet<String> {
        &self.preserved_names
    }

    pub fn canonical_names(&self) -> BTreeSet<String> {
        self.preserved_names
            .iter()
            .cloned()
            .chain(self.types.values().map(|entry| entry.canonical_name.clone()))
            .chain(self.traits.values().map(|entry| entry.canonical_name.clone()))
            .collect()
    }

    /// Maps an unambiguous local type name to its owner-qualified canonical
    /// name. Shared structs and enums use this so their field types do not
    /// depend on which module happens to emit the declaration.
    pub fn local_names_for(&self, module: &str) -> Vec<String> {
        let mut names: BTreeSet<String> = self
            .types
            .values()
            .filter(|entry| entry.owner_module == module)
            .map(|entry| entry.rnx_name.clone())
            .collect();
        names.extend(
            self.borrowed
                .get(module)
                .into_iter()
                .flat_map(|entries| entries.values())
                .map(|entry| entry.local_name.clone()),
        );
        names.into_iter().collect()
    }

    pub fn canonical_by_local(&self) -> BTreeMap<String, String> {
        let mut names: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for entry in self.types.values() {
            names.entry(entry.rnx_name.clone()).or_default().insert(entry.canonical_name.clone());
        }
        names
            .into_iter()
            .filter_map(|(local, canonical)| {
                if canonical.len() == 1 {
                    canonical.into_iter().next().map(|value| (local, value))
                } else {
                    None
                }
            })
            .collect()
    }

    /// Non-value types that other modules may reference by canonical name.
    /// Their rust paths are needed to encode opaque handles inside borrowed
    /// enum variant payloads.
    pub fn opaque_types(&self) -> Vec<&RegisteredType> {
        self.types
            .values()
            .filter(|entry| {
                !entry.is_value
                    && !(entry.is_enum
                        && self.value_enums.contains(&(entry.owner_module.clone(), entry.rnx_name.clone())))
            })
            .collect()
    }

    pub fn borrowed(&self) -> &BTreeMap<String, BTreeMap<String, BorrowedType>> {
        &self.borrowed
    }

    /// Maps each unambiguous local type name and each canonical name to its
    /// canonical wrapper name and Rust path. Config-declared constructor
    /// parameters name concrete types by their local name and resolve the
    /// Rust path and canonical wrapper name through this table.
    pub fn type_identities(&self) -> BTreeMap<String, (String, String)> {
        let mut canonicals_by_local: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for entry in self.types.values() {
            canonicals_by_local
                .entry(entry.rnx_name.clone())
                .or_default()
                .insert(entry.canonical_name.clone());
        }
        let mut out = BTreeMap::new();
        for entry in self.types.values() {
            if canonicals_by_local
                .get(&entry.rnx_name)
                .is_some_and(|canonicals| canonicals.len() == 1)
            {
                out.entry(entry.rnx_name.clone())
                    .or_insert_with(|| (entry.canonical_name.clone(), entry.rust_path.clone()));
            }
            out.entry(entry.canonical_name.clone())
                .or_insert_with(|| (entry.canonical_name.clone(), entry.rust_path.clone()));
        }
        out
    }

    /// Owner-qualified name and local name of each registered value struct.
    /// Borrowers seed the qualified declaration so the same Rust type keeps one
    /// identity across crate boundaries.
    pub fn value_aliases(&self) -> Vec<(String, String)> {
        self.types
            .values()
            .filter(|entry| entry.is_value && !entry.is_enum)
            .map(|entry| (entry.canonical_name.clone(), entry.rnx_name.clone()))
            .collect()
    }

    /// Canonical names of value types imported from another declared crate.
    /// These are the only declarations that must keep their owner prefix in
    /// every module so a borrowed enum and its payload decoder agree.
    pub fn borrowed_value_names(&self) -> BTreeSet<String> {
        self.borrowed
            .iter()
            .flat_map(|(module, entries)| entries.values().filter_map(move |entry| {
                (entry.is_value && entry.owner_module != *module).then(|| entry.name.clone())
            }))
            .collect()
    }

    /// Records which enums the owner module actually lowers as rnx value enums.
    /// Only these may be borrowed as values; other enums stay opaque.
    pub fn mark_value_enums(&mut self, module: &str, names: &BTreeSet<String>) {
        for name in names {
            self.value_enums.insert((module.to_string(), name.clone()));
        }
    }

    pub fn canonical_item<'a>(
        &self,
        canonical: &str,
        items: &'a BTreeMap<String, Vec<RustItem>>,
    ) -> Option<(String, &'a RustItem)> {
        for (module, module_items) in items {
            let crate_name = self
                .module_crates
                .get(module)
                .cloned()
                .unwrap_or_else(|| module.clone())
                .replace('-', "_");
            for item in module_items {
                if !item.reachable || item.owner.is_some() {
                    continue;
                }
                if !matches!(item.shape, Some(TypeShape::Struct { .. } | TypeShape::Enum { .. })) {
                    continue;
                }
                let name = format!("{}{}", canonical_tag(&crate_name), crate::rustdep::docs::rnx_type_name(&item.name));
                if name == canonical {
                    return Some((module.clone(), item));
                }
            }
        }
        None
    }

    pub fn borrowed_info(&self, module: &str, name: &str) -> Option<&BorrowedType> {
        self.borrowed.get(module)?.get(name)
    }

    pub fn borrowed_entries(&self, module: &str) -> Vec<BorrowedType> {
        let mut entries: Vec<BorrowedType> = self
            .borrowed
            .get(module)
            .map(|entries| entries.values().cloned().collect())
            .unwrap_or_default();
        entries.sort_by(|left, right| left.name.cmp(&right.name));
        entries
    }

    /// Owner modules first, then deterministic name tie-break. A module that
    /// borrows a value struct or enum from another declared crate must lower
    /// after that crate so the canonical type is already registered.
    pub fn module_order(&self, items: &BTreeMap<String, Vec<RustItem>>) -> Vec<String> {
        let mut edges: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (module, module_items) in items {
            let mut paths: BTreeSet<Vec<String>> = BTreeSet::new();
            for item in module_items {
                if let Some(sig) = &item.typed_signature {
                    collect_paths(sig, &mut paths);
                }
                for ty in item.callback_params.values() {
                    collect_ty_paths(ty, &mut paths);
                }
                for args in item.trait_bound_args.values() {
                    for ty in args {
                        collect_ty_paths(ty, &mut paths);
                    }
                }
                collect_shape_paths(&item.shape, &mut paths);
            }
            for path in paths {
                if let Some(owner) = self.resolve_named(module, &path)
                    && owner.owner_module != *module
                {
                    edges.entry(module.clone()).or_default().insert(owner.owner_module.clone());
                }
            }
            edges.entry(module.clone()).or_default();
        }
        let mut order = Vec::new();
        let mut done: BTreeSet<String> = BTreeSet::new();
        while order.len() < edges.len() {
            let mut progressed = false;
            for (module, deps) in &edges {
                if done.contains(module) || !deps.iter().all(|dep| done.contains(dep)) {
                    continue;
                }
                done.insert(module.clone());
                order.push(module.clone());
                progressed = true;
            }
            if !progressed {
                for module in edges.keys() {
                    if !done.contains(module) {
                        done.insert(module.clone());
                        order.push(module.clone());
                    }
                }
            }
        }
        order
    }

    /// Records a sibling reference and returns the canonical name to emit in
    /// the borrowing wrapper.
    pub fn borrow(&mut self, from_module: &str, path: &[String]) -> Option<String> {
        let resolved = self.resolve_named(from_module, path)?.clone();
        if resolved.owner_module == from_module {
            return None;
        }
        let is_value = resolved.is_value
            || (resolved.is_enum
                && self.value_enums.contains(&(resolved.owner_module.clone(), resolved.rnx_name.clone())));
        let info = BorrowedType {
            name: resolved.canonical_name.clone(),
            owner_module: resolved.owner_module.clone(),
            rust_path: resolved.rust_path.clone(),
            is_value,
            is_enum: resolved.is_enum,
            local_name: resolved.rnx_name.clone(),
        };
        self.borrowed
            .entry(from_module.to_string())
            .or_default()
            .insert(info.name.clone(), info);
        self.preserved_names.insert(resolved.canonical_name.clone());
        Some(resolved.canonical_name)
    }

    /// Resolves a short local type name (as used in trait method signatures)
    /// to the owner's canonical wrapper name and records the borrow.
    pub fn borrow_local_name(&mut self, from_module: &str, name: &str) -> Option<String> {
        let matched: Vec<RegisteredType> = self
            .types
            .values()
            .filter(|entry| {
                entry.rnx_name == name && entry.owner_module != from_module && !entry.is_enum
            })
            .cloned()
            .collect();
        let canonicals: BTreeSet<String> = matched
            .iter().map(|entry| entry.canonical_name.clone()).collect();
        if canonicals.len() != 1 {
            return None;
        }
        let canonical = canonicals.iter().next().cloned().unwrap_or_default();
        let resolved = matched.iter().find(|entry| entry.canonical_name == canonical)?;
        let info = BorrowedType {
            name: resolved.canonical_name.clone(),
            owner_module: resolved.owner_module.clone(),
            rust_path: resolved.rust_path.clone(),
            is_value: resolved.is_value,
            is_enum: resolved.is_enum,
            local_name: resolved.rnx_name.clone(),
        };
        self.borrowed
            .entry(from_module.to_string())
            .or_default()
            .insert(info.name.clone(), info);
        self.preserved_names.insert(resolved.canonical_name.clone());
        Some(resolved.canonical_name.clone())
    }

    /// Borrows a payload type of a borrowed value enum by canonical or local
    /// name. Value structs are skipped because the struct alias seeding
    /// already carries them; opaque payloads and nested enums register here
    /// so the borrower encodes them with the owner's identity.
    pub fn borrow_payload_name(&mut self, from_module: &str, name: &str) -> Option<String> {
        let matched: Vec<RegisteredType> = self
            .types
            .values()
            .filter(|entry| entry.canonical_name == name || entry.rnx_name == name)
            .cloned()
            .collect();
        let canonicals: BTreeSet<String> = matched
            .iter()
            .map(|entry| entry.canonical_name.clone())
            .collect();
        if canonicals.len() != 1 {
            return None;
        }
        let canonical = canonicals.iter().next().cloned().unwrap_or_default();
        let resolved = matched.iter().find(|entry| entry.canonical_name == canonical)?;
        if resolved.is_value && !resolved.is_enum {
            return None;
        }
        let mut path = vec![resolved.key.crate_name.clone()];
        path.extend(resolved.key.path.iter().cloned());
        self.borrow(from_module, &path)
    }

    /// Promotes a non-value external struct reached through a public re-export
    /// into a registered opaque owned by the re-exporting module.
    pub fn promote_reexport(&mut self, module: &str, item: &RustItem) -> Option<RegisteredType> {
        let crate_name = item_external_crate(item)?;
        if !matches!(item.shape, Some(TypeShape::Struct { all_public: false, .. })) {
            return None;
        }
        let segments: Vec<String> = item.rust_def_path.iter().skip(2).cloned().collect();
        if segments.is_empty() {
            return None;
        }
        let qualified = crate_name.replace('-', "_");
        let key = SymbolKey {
            crate_name: qualified.clone(),
            path: segments.clone(),
        };
        let name = rnx_name(&item.name);
        let canonical = format!("{}{}", canonical_tag(&qualified), name);
        let entry = RegisteredType {
            key: SymbolKey {
                crate_name: qualified.clone(),
                path: segments.clone(),
            },
            owner_module: module.to_string(),
            rnx_name: name,
            canonical_name: canonical.clone(),
            rust_path: format!("crate::{qualified}::{}", segments.join("::")),
            is_value: false,
            is_enum: false,
        };
        self.types.insert(key, entry.clone());
        self.preserved_names.insert(canonical);
        Some(entry)
    }

    /// Finds every canonical name a module's signatures and shapes refer to
    /// and records them as borrows. Returns the paths that were resolved so the
    /// caller can substitute them in the typed AST.
    pub fn collect_borrows(
        &mut self,
        module: &str,
        items: &[RustItem],
    ) -> BTreeMap<Vec<String>, String> {
        let mut found: BTreeSet<Vec<String>> = BTreeSet::new();
        for item in items {
            if let Some(sig) = &item.typed_signature {
                collect_paths(sig, &mut found);
            }
            for ty in item.callback_params.values() {
                collect_ty_paths(ty, &mut found);
            }
            for args in item.trait_bound_args.values() {
                for ty in args {
                    collect_ty_paths(ty, &mut found);
                }
            }
            if let Some(TypeShape::Struct { fields, .. }) = &item.shape {
                for (_, ty) in fields {
                    collect_ty_paths(ty, &mut found);
                }
            }
        }
        let mut enum_paths: BTreeSet<Vec<String>> = BTreeSet::new();
        for item in items {
            if let Some(TypeShape::Enum { variants, .. }) = &item.shape {
                for (_, fields) in variants {
                    for ty in fields {
                        collect_ty_paths(ty, &mut enum_paths);
                    }
                }
            }
        }
        for path in enum_paths {
            if let Some(resolved) = self.resolve_named(module, &path)
                && resolved.is_enum
                && self.value_enums.contains(&(resolved.owner_module.clone(), resolved.rnx_name.clone()))
            {
                found.insert(path);
            }
        }
        let mut substitutions = BTreeMap::new();
        for path in found {
            if let Some(canonical) = self.borrow(module, &path) {
                substitutions.insert(path, canonical);
            }
        }
        let mut local_names: BTreeSet<String> = BTreeSet::new();
        let module_root = module.split('/').next().unwrap_or(module);
        for item in items {
            if item.rust_def_path.first().map(String::as_str) == Some(module_root) {
                continue;
            }
            if let Some(sig) = &item.typed_signature {
                for (_, ty) in &sig.params {
                    collect_ty_local_names(ty, &mut local_names);
                }
                if let Some(result) = &sig.result {
                    collect_ty_local_names(result, &mut local_names);
                }
            }
            match &item.shape {
                Some(TypeShape::Struct { fields, .. }) => {
                    for (_, ty) in fields {
                        collect_ty_local_names(ty, &mut local_names);
                    }
                }
                Some(TypeShape::Enum { variants, .. }) => {
                    for (_, fields) in variants {
                        for ty in fields {
                            collect_ty_local_names(ty, &mut local_names);
                        }
                    }
                }
                _ => {}
            }
        }
        for name in local_names {
            if let Some(canonical) = self.borrow_local_name(module, &name) {
                substitutions.insert(vec![name], canonical);
            }
        }
        substitutions
    }
}

fn collect_shape_paths(shape: &Option<TypeShape>, out: &mut BTreeSet<Vec<String>>) {
    match shape {
        Some(TypeShape::Struct { fields, .. }) => {
            for (_, ty) in fields {
                collect_ty_paths(ty, out);
            }
        }
        Some(TypeShape::Enum { variants, .. }) => {
            for (_, fields) in variants {
                for ty in fields {
                    collect_ty_paths(ty, out);
                }
            }
        }
        _ => {}
    }
}

pub fn collect_sig_paths(sig: &FnSig, out: &mut BTreeSet<Vec<String>>) {
    collect_paths(sig, out)
}

pub fn collect_all_sig_paths(sig: &FnSig, out: &mut BTreeSet<Vec<String>>) {
    for (_, ty) in &sig.params {
        collect_all_ty_paths(ty, out);
    }
    if let Some(result) = &sig.result {
        collect_all_ty_paths(result, out);
    }
}

fn collect_all_ty_paths(ty: &RnxTy, out: &mut BTreeSet<Vec<String>>) {
    match ty {
        RnxTy::Named { path, args } => {
            out.insert(path.clone());
            for arg in args {
                collect_all_ty_paths(arg, out);
            }
        }
        RnxTy::Slice(inner) | RnxTy::Array(inner, _) | RnxTy::Vec(inner) | RnxTy::Option(inner)
        | RnxTy::Result(inner, _) | RnxTy::Future(inner) | RnxTy::Iterator(inner)
        | RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } => collect_all_ty_paths(inner, out),
        RnxTy::Tuple(items) => items.iter().for_each(|item| collect_all_ty_paths(item, out)),
        RnxTy::Callback { inputs, output, .. } => {
            inputs.iter().for_each(|item| collect_all_ty_paths(item, out));
            if let Some(output) = output {
                collect_all_ty_paths(output, out);
            }
        }
        _ => {}
    }
}

pub fn collect_item_shape_paths(item: &RustItem, out: &mut BTreeSet<Vec<String>>) {
    collect_shape_paths(&item.shape, out)
}

fn collect_paths(sig: &FnSig, out: &mut BTreeSet<Vec<String>>) {
    for (_, ty) in &sig.params {
        collect_ty_paths(ty, out);
    }
    if let Some(result) = &sig.result {
        collect_ty_paths(result, out);
    }
}

pub fn collect_ty_local_names(ty: &RnxTy, out: &mut BTreeSet<String>) {
    match ty {
        RnxTy::Named { path, args } => {
            if let Some(last) = path.last() {
                out.insert(last.clone());
            }
            for arg in args {
                collect_ty_local_names(arg, out);
            }
        }
        RnxTy::Slice(inner) | RnxTy::Array(inner, _) | RnxTy::Vec(inner) | RnxTy::Option(inner)
        | RnxTy::Result(inner, _) | RnxTy::Future(inner) | RnxTy::Iterator(inner)
        | RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } => collect_ty_local_names(inner, out),
        RnxTy::Tuple(items) => items.iter().for_each(|item| collect_ty_local_names(item, out)),
        RnxTy::Callback { inputs, output, .. } => {
            inputs.iter().for_each(|item| collect_ty_local_names(item, out));
            if let Some(output) = output {
                collect_ty_local_names(output, out);
            }
        }
        RnxTy::ImplTrait { traits, target, .. } => { for arg in traits.iter().flat_map(|b| b.args.iter()) { collect_ty_local_names(arg, out); } collect_ty_local_names(target, out); },
        _ => {}
    }
}

fn collect_ty_paths(ty: &RnxTy, out: &mut BTreeSet<Vec<String>>) {
    match ty {
        RnxTy::Named { path, args } => {
            if path.len() > 1 {
                out.insert(path.clone());
            }
            for arg in args {
                collect_ty_paths(arg, out);
            }
        }
        RnxTy::Slice(inner)
        | RnxTy::Array(inner, _)
        | RnxTy::Vec(inner)
        | RnxTy::Option(inner)
        | RnxTy::Result(inner, _)
        | RnxTy::Future(inner)
        | RnxTy::Iterator(inner)
        | RnxTy::Ref { inner, .. }
        | RnxTy::Ptr { inner, .. } => collect_ty_paths(inner, out),
        RnxTy::Tuple(items) => items.iter().for_each(|item| collect_ty_paths(item, out)),
        RnxTy::Callback { inputs, output, .. } => {
            inputs.iter().for_each(|item| collect_ty_paths(item, out));
            if let Some(output) = output {
                collect_ty_paths(output, out);
            }
        }
        RnxTy::ImplTrait { traits, target, .. } => { for arg in traits.iter().flat_map(|b| b.args.iter()) { collect_ty_paths(arg, out); } collect_ty_paths(target, out); },
        _ => {}
    }
}

pub fn substitute_ty(ty: &mut RnxTy, substitutions: &BTreeMap<Vec<String>, String>) {
    match ty {
        RnxTy::Named { path, args } => {
            if let Some(canonical) = substitutions.get(path) {
                *path = vec![canonical.clone()];
            }
            for arg in args {
                substitute_ty(arg, substitutions);
            }
        }
        RnxTy::Slice(inner)
        | RnxTy::Array(inner, _)
        | RnxTy::Vec(inner)
        | RnxTy::Option(inner)
        | RnxTy::Future(inner)
        | RnxTy::Iterator(inner)
        | RnxTy::Ref { inner, .. }
        | RnxTy::Ptr { inner, .. } => substitute_ty(inner, substitutions),
        RnxTy::Result(ok, err) => {
            substitute_ty(ok, substitutions);
            substitute_ty(err, substitutions);
        }
        RnxTy::Assoc { self_ty, trait_args, args, .. } => {
            substitute_ty(self_ty, substitutions);
            for arg in trait_args.iter_mut().chain(args.iter_mut()) {
                substitute_ty(arg, substitutions);
            }
        }
        RnxTy::Tuple(items) => items.iter_mut().for_each(|item| substitute_ty(item, substitutions)),
        RnxTy::Callback { inputs, output, .. } => {
            inputs.iter_mut().for_each(|item| substitute_ty(item, substitutions));
            if let Some(output) = output {
                substitute_ty(output, substitutions);
            }
        }
        RnxTy::ImplTrait { traits, target, .. } => { for arg in traits.iter_mut().flat_map(|b| b.args.iter_mut()) { substitute_ty(arg, substitutions); } substitute_ty(target, substitutions); },
        _ => {}
    }
}

pub fn apply_substitutions(items: &mut [RustItem], substitutions: &BTreeMap<Vec<String>, String>) {
    for item in items {
        if let Some(owner) = item.owner.clone() {
            let mut candidates: BTreeSet<String> = BTreeSet::new();
            for (path, canonical) in substitutions.iter() {
                if path.last().map(String::as_str) == Some(owner.as_str()) {
                    candidates.insert(canonical.clone());
                }
            }
            if candidates.len() == 1 {
                item.owner = candidates.into_iter().next();
            }
        }
        if let Some(sig) = item.typed_signature.as_mut() {
            for (_, ty) in sig.params.iter_mut() {
                substitute_ty(ty, substitutions);
            }
            if let Some(result) = sig.result.as_mut() {
                substitute_ty(result, substitutions);
            }
        }
        for ty in item.callback_params.values_mut() {
            substitute_ty(ty, substitutions);
        }
        for args in item.trait_bound_args.values_mut() {
            args.iter_mut().for_each(|ty| substitute_ty(ty, substitutions));
        }
        if let Some(TypeShape::Struct { fields, .. }) = item.shape.as_mut() {
            for (_, ty) in fields.iter_mut() {
                substitute_ty(ty, substitutions);
            }
        }
        if let Some(TypeShape::Enum { variants, .. }) = item.shape.as_mut() {
            for (_, fields) in variants.iter_mut() {
                for ty in fields.iter_mut() {
                    substitute_ty(ty, substitutions);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rustdep::docs::RustItemKind;

    fn item(name: &str, path: &[&str], shape: bool) -> RustItem {
        RustItem {
            name: name.to_string(),
            path: path.iter().map(|part| part.to_string()).collect(),
            kind: RustItemKind::Struct,
            reachable: true,
            shape: Some(TypeShape::Struct {
                type_params: Vec::new(),
                fields: Vec::new(),
                all_public: shape,
            }),
            ..Default::default()
        }
    }

    fn crate_map() -> BTreeMap<String, String> {
        BTreeMap::from([
            ("alpha".to_string(), "alpha".to_string()),
            ("beta".to_string(), "beta".to_string()),
        ])
    }

    #[test]
    fn owner_modules_lower_before_their_borrowers() {
        let mut borrower = item("override_image", &[], false);
        borrower.kind = RustItemKind::Function;
        borrower.typed_signature = Some(FnSig {
            params: vec![("texture".to_string(), RnxTy::Named {
                path: vec!["wgpu".to_string(), "texture".to_string(), "TextureAspect".to_string()],
                args: Vec::new(),
            })],
            result: None,
        });
        let items = BTreeMap::from([
            ("vello".to_string(), vec![borrower]),
            ("wgpu".to_string(), vec![item("TextureAspect", &["texture", "TextureAspect"], true)]),
        ]);
        let crate_map = BTreeMap::from([
            ("vello".to_string(), "vello".to_string()),
            ("wgpu".to_string(), "wgpu".to_string()),
        ]);
        let registry = WorkspaceRegistry::build(&items, &BTreeMap::new(), &crate_map);
        let order = registry.module_order(&items);
        assert!(
            order.iter().position(|module| module == "wgpu")
                < order.iter().position(|module| module == "vello"),
            "{order:?}"
        );
    }

    #[test]
    fn sibling_opaque_paths_resolve_to_the_owner_canonical_name() {
        let items = BTreeMap::from([(
            "alpha".to_string(),
            vec![item("Window", &["window", "Window"], false)],
        )]);
        let registry = WorkspaceRegistry::build(&items, &BTreeMap::new(), &crate_map());
        let path = vec!["alpha".to_string(), "window".to_string(), "Window".to_string()];
        let resolved = registry.resolve_named("beta", &path).unwrap();
        assert_eq!(resolved.canonical_name, "AlphaWindow");
        assert_eq!(resolved.rust_path, "crate::alpha::window::Window");
    }

    #[test]
    fn sibling_traits_resolve_by_crate_qualified_name() {
        let def = TraitDef {
            crate_name: None,
            name: "ActivationHandler".to_string(),
            path: vec!["ActivationHandler".to_string()],
            rust_path: "crate::ActivationHandler".to_string(),
            type_params: Vec::new(),
            type_param_defaults: Vec::new(),
            lifetimes: 0,
            methods: Vec::new(),
            supertraits: Vec::new(),
            doc: String::new(),
        };
        let traits = BTreeMap::from([("alpha".to_string(), vec![def])]);
        let registry = WorkspaceRegistry::build(&BTreeMap::new(), &traits, &crate_map());
        let resolved = registry.resolve_trait("ActivationHandler").unwrap();
        assert_eq!(resolved.canonical_name, "AlphaActivationHandler");
        assert_eq!(resolved.owner_module, "alpha");
    }

    #[test]
    fn ambiguous_trait_names_stay_unresolved() {
        let def = TraitDef {
            crate_name: None,
            name: "Handler".to_string(),
            path: vec!["Handler".to_string()],
            rust_path: "crate::Handler".to_string(),
            type_params: Vec::new(),
            type_param_defaults: Vec::new(),
            lifetimes: 0,
            methods: Vec::new(),
            supertraits: Vec::new(),
            doc: String::new(),
        };
        let traits = BTreeMap::from([
            ("alpha".to_string(), vec![def.clone()]),
            ("beta".to_string(), vec![def]),
        ]);
        let registry = WorkspaceRegistry::build(&BTreeMap::new(), &traits, &crate_map());
        assert!(registry.resolve_trait("Handler").is_none());
    }

    #[test]
    fn non_value_reexport_is_promoted_to_an_opaque() {
        let mut item = item("ImageData", &["image", "ImageData"], false);
        item.rust_def_path = vec![
            "$external".to_string(),
            "peniko".to_string(),
            "image".to_string(),
            "ImageData".to_string(),
        ];
        let mut registry = WorkspaceRegistry::default();
        let promoted = registry.promote_reexport("vello", &item).unwrap();
        assert_eq!(promoted.canonical_name, "PenikoImageData");
        assert_eq!(promoted.rust_path, "crate::peniko::image::ImageData");
        assert!(!promoted.is_value);
        assert!(registry.preserved_names().contains("PenikoImageData"));
    }

    #[test]
    fn borrowed_types_use_owner_names_and_are_collision_safe() {
        let items = BTreeMap::from([
            (
                "alpha".to_string(),
                vec![item("Widget", &["Widget"], false)],
            ),
            (
                "beta".to_string(),
                vec![item("Widget", &["Widget"], false)],
            ),
        ]);
        let mut registry = WorkspaceRegistry::build(&items, &BTreeMap::new(), &crate_map());
        let path = vec!["alpha".to_string(), "Widget".to_string()];
        let canonical = registry.borrow("beta", &path).unwrap();
        assert_eq!(canonical, "AlphaWidget");
        let externals = registry.borrowed_externals("beta");
        assert_eq!(externals.get("AlphaWidget").unwrap(), "crate::alpha::Widget");
        assert_eq!(registry.borrowed_info("beta", "AlphaWidget").unwrap().owner_module, "alpha");
    }

    #[test]
    fn marked_value_enums_borrow_as_values_and_unmarked_stay_opaque() {
        let enum_item = RustItem {
            name: "Event".to_string(),
            path: vec!["Event".to_string()],
            kind: RustItemKind::Enum,
            reachable: true,
            shape: Some(TypeShape::Enum {
                type_params: Vec::new(),
                variants: vec![("Quit".to_string(), Vec::new())],
                field_names: BTreeMap::new(),
            }),
            ..Default::default()
        };
        let items = BTreeMap::from([("alpha".to_string(), vec![enum_item])]);
        let path = vec!["alpha".to_string(), "Event".to_string()];

        let mut opaque = WorkspaceRegistry::build(&items, &BTreeMap::new(), &crate_map());
        assert_eq!(opaque.borrow("beta", &path).as_deref(), Some("AlphaEvent"));
        let entry = opaque.borrowed_entries("beta").into_iter()
            .find(|entry| entry.name == "AlphaEvent").unwrap();
        assert!(entry.is_enum && !entry.is_value, "{entry:?}");
        assert!(opaque.borrowed_externals("beta").contains_key("AlphaEvent"));

        let mut shared = WorkspaceRegistry::build(&items, &BTreeMap::new(), &crate_map());
        shared.mark_value_enums("alpha", &BTreeSet::from(["Event".to_string()]));
        assert_eq!(shared.borrow("beta", &path).as_deref(), Some("AlphaEvent"));
        let entry = shared.borrowed_entries("beta").into_iter()
            .find(|entry| entry.name == "AlphaEvent").unwrap();
        assert!(entry.is_enum && entry.is_value, "{entry:?}");
        assert!(shared.borrowed_externals("beta").is_empty());
    }

    #[test]
    fn value_structs_borrow_the_owner_canonical_name_without_becoming_opaques() {
        let items = BTreeMap::from([(
            "alpha".to_string(),
            vec![item("Box", &["Box"], true)],
        )]);
        let mut registry = WorkspaceRegistry::build(&items, &BTreeMap::new(), &crate_map());
        let path = vec!["alpha".to_string(), "Box".to_string()];
        assert_eq!(registry.borrow("beta", &path).as_deref(), Some("AlphaBox"));
        assert!(registry.borrowed_externals("beta").is_empty());
        assert!(registry.borrowed_entries("beta").iter().any(|entry| entry.is_value));
    }

    #[test]
    fn signatures_rewrite_sibling_paths_to_canonical_names() {
        let items = BTreeMap::from([(
            "alpha".to_string(),
            vec![item("Window", &["window", "Window"], false)],
        )]);
        let mut registry = WorkspaceRegistry::build(&items, &BTreeMap::new(), &crate_map());
        let mut items = BTreeMap::from([(
            "beta".to_string(),
            vec![RustItem {
                name: "process_event".to_string(),
                kind: RustItemKind::Function,
                reachable: true,
                typed_signature: Some(FnSig {
                    params: vec![(
                        "window".to_string(),
                        RnxTy::Named {
                            path: vec![
                                "alpha".to_string(),
                                "window".to_string(),
                                "Window".to_string(),
                            ],
                            args: Vec::new(),
                        },
                    )],
                    result: None,
                }),
                ..Default::default()
            }],
        )]);
        for (module, module_items) in &mut items {
            let substitutions = registry.collect_borrows(module, module_items);
            apply_substitutions(module_items, &substitutions);
        }
        let sig = items["beta"][0].typed_signature.as_ref().unwrap();
        assert_eq!(sig.params[0].1.ty_text(), "AlphaWindow");
    }

    #[test]
    fn owner_rewrites_to_the_unique_canonical_name() {
        let mut method = RustItem {
            name: "process".to_string(),
            kind: RustItemKind::Method,
            reachable: true,
            owner: Some("Window".to_string()),
            ..Default::default()
        };
        let substitutions = BTreeMap::from([(
            vec!["alpha".to_string(), "window".to_string(), "Window".to_string()],
            "AlphaWindow".to_string(),
        )]);
        apply_substitutions(std::slice::from_mut(&mut method), &substitutions);
        assert_eq!(method.owner.as_deref(), Some("AlphaWindow"));

        let mut ambiguous = method.clone();
        ambiguous.owner = Some("Window".to_string());
        let substitutions = BTreeMap::from([
            (vec!["alpha".to_string(), "Window".to_string()], "AlphaWindow".to_string()),
            (vec!["beta".to_string(), "Window".to_string()], "BetaWindow".to_string()),
        ]);
        apply_substitutions(std::slice::from_mut(&mut ambiguous), &substitutions);
        assert_eq!(ambiguous.owner.as_deref(), Some("Window"));
    }
}

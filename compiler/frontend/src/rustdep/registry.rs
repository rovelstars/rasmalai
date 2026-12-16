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
    config_opaque_paths: BTreeMap<String, BTreeMap<String, String>>,
    types_by_crate_last: BTreeMap<(String, String), BTreeSet<SymbolKey>>,
    types_by_owner_path: BTreeMap<(String, Vec<String>), BTreeSet<SymbolKey>>,
    types_by_rnx_name: BTreeMap<String, BTreeSet<SymbolKey>>,
    types_by_canonical_name: BTreeMap<String, BTreeSet<SymbolKey>>,
    traits_by_name: BTreeMap<String, BTreeSet<(String, String)>>,
    borrowed_by_local: BTreeMap<(String, String), BTreeSet<String>>,
    canonical_index: BTreeMap<String, (String, usize)>,
    canonical_index_source: usize,
    canonical_index_module_lens: BTreeMap<String, usize>,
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

fn is_canonical_item(item: &RustItem) -> bool {
    item.reachable
        && item.owner.is_none()
        && matches!(item.shape, Some(TypeShape::Struct { .. } | TypeShape::Enum { .. }))
}

fn item_canonical_name(crate_name: &str, item: &RustItem) -> String {
    let qualified = crate::rustdep::docs::item_external_crate(item)
        .map(|name| name.replace('-', "_"))
        .unwrap_or_else(|| crate_name.to_string());
    format!(
        "{}{}",
        canonical_tag(&qualified),
        crate::rustdep::docs::rnx_type_name(&item.name)
    )
}

fn public_module_ident(name: &str) -> String {
    let ident: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' })
        .collect();
    if ident.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        format!("_{ident}")
    } else {
        ident
    }
}

fn is_direct_crate(qualified: &str, module_crates: &BTreeMap<String, String>) -> bool {
    module_crates.keys().any(|module| public_module_ident(module) == qualified)
        || module_crates.values().any(|crate_name| crate_name.replace('-', "_") == qualified)
}

fn reexport_evidence_owner(
    items: &BTreeMap<String, Vec<RustItem>>,
    qualified: &str,
    segments: &[String],
) -> Option<String> {
    let mut full = vec![qualified.to_string()];
    full.extend(segments.iter().cloned());
    let ends_with_full = |segments: &[String]| {
        segments.len() >= full.len() && segments[segments.len() - full.len()..] == full[..]
    };
    for (module, module_items) in items {
        if public_module_ident(module) == qualified {
            continue;
        }
        if module_items.iter().any(|item| {
            item.name == qualified
                && item.rust_def_path.first().map(String::as_str)
                    != Some(crate::rustdep::docs::EXTERNAL_PREFIX)
                && (item.path == [qualified.to_string()]
                    || item.rust_def_path == [qualified.to_string()]
                    || item.rust_def_path == [module.clone(), qualified.to_string()])
        }) {
            return Some(module.clone());
        }
    }
    for marked in [false, true] {
        for (module, module_items) in items {
            if public_module_ident(module) == qualified {
                continue;
            }
            if module_items.iter().any(|item| {
                (item.rust_def_path.first().map(String::as_str)
                    == Some(crate::rustdep::docs::EXTERNAL_PREFIX))
                    == marked
                    && ends_with_full(&item.rust_def_path)
            }) {
                return Some(module.clone());
            }
        }
    }
    for (module, module_items) in items {
        if public_module_ident(module) == qualified {
            continue;
        }
        if module_items.iter().any(|item| item.path == full) {
            return Some(module.clone());
        }
    }
    None
}

fn reachable_rust_path(
    qualified: &str,
    segments: &[String],
    owner_module: &str,
    module_crates: &BTreeMap<String, String>,
) -> String {
    let tail = segments.join("::");
    let owner_known = module_crates
        .keys()
        .any(|module| public_module_ident(module) == public_module_ident(owner_module));
    if tail.is_empty() {
        return format!("crate::{qualified}");
    }
    if is_direct_crate(qualified, module_crates) || !owner_known {
        format!("crate::{qualified}::{tail}")
    } else {
        format!("crate::{}::{qualified}::{tail}", public_module_ident(owner_module))
    }
}

fn config_path_segments(raw: &str) -> Option<Vec<String>> {
    if raw.contains('<') {
        return None;
    }
    let mut segments: Vec<String> = raw
        .trim()
        .trim_start_matches("::")
        .split("::")
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect();
    while matches!(
        segments.first().map(String::as_str),
        Some("crate") | Some(crate::rustdep::docs::EXTERNAL_PREFIX)
    ) {
        segments.remove(0);
    }
    if segments.is_empty()
        || matches!(segments[0].as_str(), "std" | "core" | "alloc")
    {
        return None;
    }
    Some(segments)
}

fn config_evidence_for(
    paths: &BTreeMap<String, BTreeMap<String, String>>,
    module_crates: &BTreeMap<String, String>,
    qualified: &str,
    tail: &[String],
) -> Option<(String, String)> {
    let last = tail.last()?;
    let mut found: BTreeMap<String, String> = BTreeMap::new();
    for (module, entries) in paths {
        let owner_crate = module_crates
            .get(module)
            .map(|name| name.replace('-', "_"))
            .unwrap_or_else(|| public_module_ident(module));
        for raw in entries.values() {
            let Some(segments) = config_path_segments(raw) else { continue };
            if segments.last().map(String::as_str) != Some(last.as_str()) {
                continue;
            }
            let first = &segments[0];
            if first != &public_module_ident(module) && first != &owner_crate {
                continue;
            }
            let before_last = segments.len().checked_sub(2).map(|index| segments[index].as_str());
            if before_last != Some(qualified) && qualified != owner_crate {
                continue;
            }
            let rust_path = if raw.trim_start().starts_with("crate::") {
                raw.trim().to_string()
            } else {
                format!("crate::{}", raw.trim().trim_start_matches("::"))
            };
            found.entry(module.clone()).or_insert(rust_path);
        }
    }
    if found.is_empty() {
        None
    } else {
        found.into_iter().next()
    }
}

fn public_segments(item: &RustItem, _crate_name: &str) -> Vec<String> {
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
        config_opaque_paths: &BTreeMap<String, BTreeMap<String, String>>,
    ) -> Self {
        let mut registry = Self::default();
        registry.config_opaque_paths = config_opaque_paths.clone();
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
                let mut owner_module = module.clone();
                let evidence_owner = reexport_evidence_owner(items, &qualified, &segments);
                let mut rust_path = match evidence_owner.as_deref() {
                    Some(evidence_owner) => {
                        reachable_rust_path(&qualified, &segments, evidence_owner, module_crates)
                    }
                    None => {
                        if is_direct_crate(&qualified, module_crates) || qualified == crate_name {
                            format!("crate::{qualified}::{}", segments.join("::"))
                        } else {
                            format!(
                                "crate::{}::{qualified}::{}",
                                public_module_ident(module),
                                segments.join("::")
                            )
                        }
                    }
                };
                if let Some((config_owner, config_path)) = config_evidence_for(
                    config_opaque_paths,
                    module_crates,
                    &qualified,
                    &segments,
                ) {
                    owner_module = config_owner;
                    rust_path = config_path;
                } else if !item.routed_path.is_empty() {
                    owner_module = item.routed_path[0].clone();
                    let routed_root = item.routed_path[0].clone();
                    rust_path = if is_direct_crate(&routed_root, module_crates) {
                        format!("crate::{}", item.routed_path.join("::"))
                    } else if let Some(evidence_owner) = evidence_owner.as_deref() {
                        format!(
                            "crate::{}::{}",
                            public_module_ident(evidence_owner),
                            item.routed_path.join("::")
                        )
                    } else if routed_root != crate_name {
                        format!(
                            "crate::{}::{}",
                            public_module_ident(module),
                            item.routed_path.join("::")
                        )
                    } else {
                        format!("crate::{}", item.routed_path.join("::"))
                    };
                }
                registry.insert_type(
                    key,
                    RegisteredType {
                        key: SymbolKey {
                            crate_name: qualified.clone(),
                            path: segments.clone(),
                        },
                        owner_module,
                        rnx_name: name,
                        canonical_name: canonical,
                        rust_path,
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
                registry.insert_trait(
                    (crate_name.clone(), def.name.clone()),
                    RegisteredTrait {
                        crate_name: crate_name.clone(),
                        name: def.name.clone(),
                        owner_module: module.clone(),
                        canonical_name: format!("{}{}", canonical_tag(&crate_name), def.name),
                    },
                );
            }
        }
        for (module, module_items) in items {
            let mut paths: BTreeSet<Vec<String>> = BTreeSet::new();
            for item in module_items.iter().filter(|item| item.reachable) {
                match &item.shape {
                    Some(TypeShape::Struct { fields, .. }) => {
                        for (_, ty) in fields {
                            collect_ty_paths(ty, &mut paths);
                        }
                    }
                    Some(TypeShape::Enum { variants, .. }) => {
                        for (_, fields) in variants {
                            for ty in fields {
                                collect_ty_paths(ty, &mut paths);
                            }
                        }
                    }
                    _ => {}
                }
            }
            for path in paths {
                let path: &[String] = match path.first().map(String::as_str) {
                    Some(prefix) if prefix == crate::rustdep::docs::EXTERNAL_PREFIX => &path[1..],
                    _ => &path,
                };
                let Some((first, tail)) = path.split_first() else { continue };
                if matches!(first.as_str(), "std" | "core" | "alloc" | "crate" | "self" | "super") {
                    continue;
                }
                let Some(last) = tail.last() else { continue };
                if !last.chars().next().is_some_and(|ch| ch.is_ascii_uppercase()) {
                    continue;
                }
                if registry.resolve_named(module, &path).is_some() {
                    continue;
                }
                let qualified = first.replace('-', "_");
                let key = SymbolKey {
                    crate_name: qualified.clone(),
                    path: tail.to_vec(),
                };
                if registry.types.contains_key(&key) {
                    continue;
                }
                let name = rnx_name(last);
                let canonical = format!("{}{}", canonical_tag(&qualified), name);
                let mut owner_module = module.clone();
                let mut is_value = false;
                let mut is_enum = false;
                for (def_module, def_items) in items.iter() {
                    let def_crate = module_crates
                        .get(def_module)
                        .cloned()
                        .unwrap_or_else(|| def_module.clone())
                        .replace('-', "_");
                    let found = def_items.iter().find(|def| {
                        if !matches!(def.shape, Some(TypeShape::Struct { .. } | TypeShape::Enum { .. })) {
                            return false;
                        }
                        let def_qualified = item_external_crate(def)
                            .map(|ext| ext.replace('-', "_"))
                            .unwrap_or_else(|| def_crate.clone());
                        def_qualified == qualified
                            && public_segments(def, &def_crate).as_slice() == tail
                    });
                    if let Some(def) = found {
                        owner_module = def_module.clone();
                        is_value = matches!(&def.shape, Some(TypeShape::Struct { all_public: true, .. }));
                        is_enum = matches!(&def.shape, Some(TypeShape::Enum { .. }));
                        break;
                    }
                }
                let mut rust_path = match reexport_evidence_owner(items, &qualified, tail) {
                    Some(evidence_owner) => {
                        reachable_rust_path(&qualified, tail, &evidence_owner, module_crates)
                    }
                    None => format!("crate::{qualified}::{}", tail.join("::")),
                };
                if let Some((config_owner, config_path)) =
                    config_evidence_for(config_opaque_paths, module_crates, &qualified, tail)
                {
                    owner_module = config_owner;
                    rust_path = config_path;
                }
                registry.insert_type(
                    key,
                    RegisteredType {
                        key: SymbolKey {
                            crate_name: qualified.clone(),
                            path: tail.to_vec(),
                        },
                        owner_module,
                        rnx_name: name,
                        canonical_name: canonical,
                        rust_path,
                        is_value,
                        is_enum,
                    },
                );
            }
        }
        registry.canonical_index_source =
            items as *const BTreeMap<String, Vec<RustItem>> as usize;
        registry.canonical_index_module_lens = items
            .iter()
            .map(|(module, module_items)| (module.clone(), module_items.len()))
            .collect();
        for (module, module_items) in items {
            let crate_name = registry
                .module_crates
                .get(module)
                .cloned()
                .unwrap_or_else(|| module.clone())
                .replace('-', "_");
            for (index, item) in module_items.iter().enumerate() {
                if !is_canonical_item(item) {
                    continue;
                }
                registry
                    .canonical_index
                    .entry(item_canonical_name(&crate_name, item))
                    .or_insert_with(|| (module.clone(), index));
            }
        }
        registry
    }

    fn insert_type(&mut self, key: SymbolKey, value: RegisteredType) {
        if let Some(old) = self.types.get(&key).cloned() {
            if let Some(last) = old.key.path.last() {
                let bucket = (old.key.crate_name.clone(), last.clone());
                let mut empty = false;
                if let Some(set) = self.types_by_crate_last.get_mut(&bucket) {
                    set.remove(&key);
                    empty = set.is_empty();
                }
                if empty {
                    self.types_by_crate_last.remove(&bucket);
                }
            }
            let owner_path = (old.owner_module.clone(), old.key.path.clone());
            let mut empty = false;
            if let Some(set) = self.types_by_owner_path.get_mut(&owner_path) {
                set.remove(&key);
                empty = set.is_empty();
            }
            if empty {
                self.types_by_owner_path.remove(&owner_path);
            }
            let mut empty = false;
            if let Some(set) = self.types_by_rnx_name.get_mut(&old.rnx_name) {
                set.remove(&key);
                empty = set.is_empty();
            }
            if empty {
                self.types_by_rnx_name.remove(&old.rnx_name);
            }
            let mut empty = false;
            if let Some(set) = self.types_by_canonical_name.get_mut(&old.canonical_name) {
                set.remove(&key);
                empty = set.is_empty();
            }
            if empty {
                self.types_by_canonical_name.remove(&old.canonical_name);
            }
        }
        if let Some(last) = value.key.path.last() {
            self.types_by_crate_last
                .entry((value.key.crate_name.clone(), last.clone()))
                .or_default()
                .insert(key.clone());
        }
        self.types_by_owner_path
            .entry((value.owner_module.clone(), value.key.path.clone()))
            .or_default()
            .insert(key.clone());
        self.types_by_rnx_name
            .entry(value.rnx_name.clone())
            .or_default()
            .insert(key.clone());
        self.types_by_canonical_name
            .entry(value.canonical_name.clone())
            .or_default()
            .insert(key.clone());
        self.types.insert(key, value);
    }

    fn insert_trait(&mut self, key: (String, String), value: RegisteredTrait) {
        if self.traits.contains_key(&key) {
            return;
        }
        self.traits_by_name
            .entry(value.name.clone())
            .or_default()
            .insert(key.clone());
        self.traits.insert(key, value);
    }

    fn insert_borrowed(&mut self, module: &str, info: BorrowedType) {
        if let Some(old) = self
            .borrowed
            .get(module)
            .and_then(|entries| entries.get(&info.name))
            .cloned()
        {
            let bucket = (module.to_string(), old.local_name.clone());
            let mut empty = false;
            if let Some(set) = self.borrowed_by_local.get_mut(&bucket) {
                set.remove(&info.name);
                empty = set.is_empty();
            }
            if empty {
                self.borrowed_by_local.remove(&bucket);
            }
        }
        self.borrowed_by_local
            .entry((module.to_string(), info.local_name.clone()))
            .or_default()
            .insert(info.name.clone());
        self.borrowed
            .entry(module.to_string())
            .or_default()
            .insert(info.name.clone(), info);
    }

    /// Resolves a named Rust path to the canonical wrapper name of its owner.
    pub fn resolve_named(&self, from_module: &str, path: &[String]) -> Option<&RegisteredType> {
        let (crate_name, tail) = path.split_first()?;
        let key = SymbolKey {
            crate_name: crate_name.clone(),
            path: tail.to_vec(),
        };
        let exact = self.types.get(&key);
        if exact.is_some_and(|found| found.owner_module == from_module) {
            return exact;
        }
        let owner_path = (from_module.to_string(), path.to_vec());
        if let Some(found) = self
            .types_by_owner_path
            .get(&owner_path)
            .and_then(|bucket| bucket.iter().next())
            .and_then(|found_key| self.types.get(found_key))
        {
            return Some(found);
        }
        if let Some(found) = exact {
            return Some(found);
        }
        let last = tail.last()?;
        let bucket = (crate_name.clone(), last.clone());
        let candidates = self.types_by_crate_last.get(&bucket)?;
        if candidates.len() == 1 {
            let found_key = candidates.iter().next()?;
            return self.types.get(found_key);
        }
        None
    }

    /// Resolves a short trait name. An ambiguous name is left unresolved so the
    /// caller reports it instead of emitting an adapter for the wrong trait.
    pub fn resolve_trait(&self, trait_name: &str) -> Option<&RegisteredTrait> {
        let bucket = self.traits_by_name.get(trait_name)?;
        if bucket.len() != 1 {
            return None;
        }
        let key = bucket.iter().next()?;
        self.traits.get(key)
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
        let source_matches = self.canonical_index_source != 0
            && self.canonical_index_source
                == items as *const BTreeMap<String, Vec<RustItem>> as usize
            && self.canonical_index_module_lens.len() == items.len()
            && items.iter().all(|(module, module_items)| {
                self.canonical_index_module_lens.get(module) == Some(&module_items.len())
            });
        if source_matches {
            let (module, index) = self.canonical_index.get(canonical)?;
            let item = items.get(module).and_then(|module_items| module_items.get(*index))?;
            if is_canonical_item(item) {
                let crate_name = self
                    .module_crates
                    .get(module)
                    .cloned()
                    .unwrap_or_else(|| module.clone())
                    .replace('-', "_");
                if item_canonical_name(&crate_name, item) == canonical {
                    return Some((module.clone(), item));
                }
            }
        }
        for (module, module_items) in items {
            let crate_name = self
                .module_crates
                .get(module)
                .cloned()
                .unwrap_or_else(|| module.clone())
                .replace('-', "_");
            for item in module_items {
                if !is_canonical_item(item) {
                    continue;
                }
                if item_canonical_name(&crate_name, item) == canonical {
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
        self.insert_borrowed(from_module, info);
        self.preserved_names.insert(resolved.canonical_name.clone());
        Some(resolved.canonical_name)
    }

    /// Resolves a short local type name (as used in trait method signatures)
    /// to the owner's canonical wrapper name and records the borrow.
    pub fn borrow_local_name(&mut self, from_module: &str, name: &str) -> Option<String> {
        let bucket = self.types_by_rnx_name.get(name)?;
        if bucket
            .iter()
            .filter_map(|key| self.types.get(key))
            .any(|entry| entry.owner_module == from_module)
        {
            return None;
        }
        let matched: Vec<RegisteredType> = bucket
            .iter()
            .filter_map(|key| self.types.get(key))
            .filter(|entry| entry.owner_module != from_module)
            .cloned()
            .collect();
        let canonicals: BTreeSet<String> = matched
            .iter().map(|entry| entry.canonical_name.clone()).collect();
        if canonicals.len() != 1 {
            return None;
        }
        let canonical = canonicals.iter().next().cloned().unwrap_or_default();
        let resolved = matched.iter().find(|entry| entry.canonical_name == canonical)?;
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
        self.insert_borrowed(from_module, info);
        self.preserved_names.insert(resolved.canonical_name.clone());
        Some(resolved.canonical_name.clone())
    }

    /// Borrows a payload type of a borrowed value enum by canonical or local
    /// name. Value structs are skipped because the struct alias seeding
    /// already carries them; opaque payloads and nested enums register here
    /// so the borrower encodes them with the owner's identity.
    pub fn borrow_payload_name(&mut self, from_module: &str, name: &str) -> Option<String> {
        let mut keys: BTreeSet<SymbolKey> = BTreeSet::new();
        if let Some(bucket) = self.types_by_rnx_name.get(name) {
            keys.extend(bucket.iter().cloned());
        }
        if let Some(bucket) = self.types_by_canonical_name.get(name) {
            keys.extend(bucket.iter().cloned());
        }
        let matched: Vec<RegisteredType> = keys
            .iter()
            .filter_map(|key| self.types.get(key))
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

    pub fn has_local_type_with_different_path(&self, module: &str, base: &str, path: &[String]) -> bool {
        let Some((first, tail)) = path.split_first() else { return false };
        let own = self.types_by_rnx_name.get(base).is_some_and(|bucket| {
            bucket.iter().any(|key| {
                (key.crate_name != *first || key.path != tail)
                    && self
                        .types
                        .get(key)
                        .is_some_and(|entry| entry.owner_module == module)
            })
        });
        if own {
            return true;
        }
        let wanted = format!("crate::{}", path.join("::"));
        let bucket = (module.to_string(), base.to_string());
        self.borrowed_by_local.get(&bucket).is_some_and(|keys| {
            keys.iter().any(|key| {
                self.borrowed
                    .get(module)
                    .and_then(|entries| entries.get(key))
                    .is_some_and(|entry| entry.rust_path != wanted)
            })
        })
    }

    pub fn register_external_path(&mut self, owner_module: &str, path: &[String]) -> Option<String> {
        let mut path = path;
        while let Some((first, rest)) = path.split_first()
            && (first == crate::rustdep::docs::EXTERNAL_PREFIX || first == "crate")
        {
            path = rest;
        }
        if path.len() < 2 {
            return None;
        }
        let first = &path[0];
        if matches!(first.as_str(), "std" | "core" | "alloc" | "self" | "super") {
            return None;
        }
        let last = path.last()?;
        if !last.chars().next().is_some_and(|ch| ch.is_ascii_uppercase()) {
            return None;
        }
        if let Some(found) = self.resolve_named(owner_module, path) {
            return Some(found.canonical_name.clone());
        }
        let qualified = first.replace('-', "_");
        let key = SymbolKey {
            crate_name: qualified.clone(),
            path: path[1..].to_vec(),
        };
        if let Some(found) = self.types.get(&key) {
            return Some(found.canonical_name.clone());
        }
        let name = rnx_name(last);
        let canonical = format!("{}{}", canonical_tag(&qualified), name);
        let mut rust_path = self
            .types
            .values()
            .find(|entry| entry.key.path.as_slice() == path)
            .map(|entry| entry.rust_path.clone())
            .unwrap_or_else(|| {
                reachable_rust_path(&qualified, &path[1..], owner_module, &self.module_crates)
            });
        let mut entry_owner = owner_module.to_string();
        if let Some((config_owner, config_path)) = config_evidence_for(
            &self.config_opaque_paths,
            &self.module_crates,
            &qualified,
            &path[1..],
        ) {
            entry_owner = config_owner;
            rust_path = config_path;
        }
        self.insert_type(
            key.clone(),
            RegisteredType {
                key,
                owner_module: entry_owner,
                rnx_name: name,
                canonical_name: canonical.clone(),
                rust_path,
                is_value: false,
                is_enum: false,
            },
        );
        Some(canonical)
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
        if let Some(existing) = self.types.get(&key).cloned() {
            self.preserved_names.insert(canonical);
            return Some(existing);
        }
        let mut full_path = vec![qualified.clone()];
        full_path.extend(segments.iter().cloned());
        let mut rust_path = self
            .types
            .values()
            .find(|entry| entry.key.path == full_path)
            .map(|entry| entry.rust_path.clone())
            .unwrap_or_else(|| reachable_rust_path(&qualified, &segments, module, &self.module_crates));
        let mut entry_owner = module.to_string();
        if let Some((config_owner, config_path)) = config_evidence_for(
            &self.config_opaque_paths,
            &self.module_crates,
            &qualified,
            &segments,
        ) {
            entry_owner = config_owner;
            rust_path = config_path;
        }
        let entry = RegisteredType {
            key: SymbolKey {
                crate_name: qualified.clone(),
                path: segments.clone(),
            },
            owner_module: entry_owner,
            rnx_name: name,
            canonical_name: canonical.clone(),
            rust_path,
            is_value: false,
            is_enum: false,
        };
        self.insert_type(key, entry.clone());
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
        for item in items {
            if crate::rustdep::docs::item_external_crate(item).is_none() {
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
        let registry = WorkspaceRegistry::build(&items, &BTreeMap::new(), &crate_map, &BTreeMap::new());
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
        let registry = WorkspaceRegistry::build(&items, &BTreeMap::new(), &crate_map(), &BTreeMap::new());
        let path = vec!["alpha".to_string(), "window".to_string(), "Window".to_string()];
        let resolved = registry.resolve_named("beta", &path).unwrap();
        assert_eq!(resolved.canonical_name, "AlphaWindow");
        assert_eq!(resolved.rust_path, "crate::alpha::window::Window");
    }

    #[test]
    fn local_name_borrow_never_shadows_an_owned_same_named_type() {
        let items = BTreeMap::from([
            ("alpha".to_string(), vec![item("Limits", &["Limits"], true)]),
            ("beta".to_string(), vec![item("Limits", &["Limits"], true)]),
        ]);
        let mut registry = WorkspaceRegistry::build(&items, &BTreeMap::new(), &crate_map(), &BTreeMap::new());
        assert_eq!(registry.borrow_local_name("alpha", "Limits"), None);
        assert_eq!(registry.borrow_local_name("beta", "Limits"), None);
        assert!(registry.borrowed_entries("alpha").is_empty(), "{:?}", registry.borrowed_entries("alpha"));
        assert!(registry.borrowed_entries("beta").is_empty(), "{:?}", registry.borrowed_entries("beta"));
    }

    #[test]
    fn sibling_traits_resolve_by_crate_qualified_name() {
        let def = TraitDef { assoc_types: Vec::new(),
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
        let registry = WorkspaceRegistry::build(&BTreeMap::new(), &traits, &crate_map(), &BTreeMap::new());
        let resolved = registry.resolve_trait("ActivationHandler").unwrap();
        assert_eq!(resolved.canonical_name, "AlphaActivationHandler");
        assert_eq!(resolved.owner_module, "alpha");
    }

    #[test]
    fn ambiguous_trait_names_stay_unresolved() {
        let def = TraitDef { assoc_types: Vec::new(),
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
        let registry = WorkspaceRegistry::build(&BTreeMap::new(), &traits, &crate_map(), &BTreeMap::new());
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
    fn transitive_type_paths_use_the_defining_crate_path() {
        let mut affine = item("Affine", &["affine", "Affine"], false);
        affine.rust_def_path = vec![
            "$external".to_string(),
            "kurbo".to_string(),
            "affine".to_string(),
            "Affine".to_string(),
        ];
        let crates = BTreeMap::from([("vello_cpu".to_string(), "vello_cpu".to_string())]);
        let items = BTreeMap::from([("vello_cpu".to_string(), vec![affine.clone()])]);
        let registry = WorkspaceRegistry::build(&items, &BTreeMap::new(), &crates, &BTreeMap::new());
        let path = vec!["kurbo".to_string(), "affine".to_string(), "Affine".to_string()];
        let resolved = registry.resolve_named("vello_cpu", &path).unwrap();
        assert_eq!(resolved.canonical_name, "KurboAffine");
        assert_eq!(resolved.rust_path, "crate::vello_cpu::kurbo::affine::Affine");

        let mut promoted_registry = WorkspaceRegistry::default();
        promoted_registry.module_crates.insert("vello_cpu".to_string(), "vello_cpu".to_string());
        let promoted = promoted_registry.promote_reexport("vello_cpu", &affine).unwrap();
        assert_eq!(promoted.rust_path, "crate::vello_cpu::kurbo::affine::Affine");

        let mut external_registry = WorkspaceRegistry::default();
        external_registry.module_crates.insert("vello_cpu".to_string(), "vello_cpu".to_string());
        let canonical = external_registry.register_external_path("vello_cpu", &path).unwrap();
        assert_eq!(canonical, "KurboAffine");
        let registered = external_registry.resolve_named("vello_cpu", &path).unwrap();
        assert_eq!(registered.rust_path, "crate::vello_cpu::kurbo::affine::Affine");

        let mut scene_affine = affine.clone();
        scene_affine.path = vec![
            "kurbo".to_string(),
            "affine".to_string(),
            "Affine".to_string(),
        ];
        let mut vello_affine = affine.clone();
        vello_affine.path = vec![
            "kurbo".to_string(),
            "affine".to_string(),
            "Affine".to_string(),
        ];
        vello_affine.rust_def_path = vec![
            "vello_cpu".to_string(),
            "kurbo".to_string(),
            "affine".to_string(),
            "Affine".to_string(),
        ];
        let both_crates = BTreeMap::from([
            ("scene".to_string(), "scene".to_string()),
            ("vello_cpu".to_string(), "vello_cpu".to_string()),
        ]);
        let both_items = BTreeMap::from([
            ("scene".to_string(), vec![scene_affine]),
            ("vello_cpu".to_string(), vec![vello_affine]),
        ]);
        let both = WorkspaceRegistry::build(&both_items, &BTreeMap::new(), &both_crates, &BTreeMap::new());
        let resolved = both.resolve_named("scene", &path).unwrap();
        assert_eq!(resolved.rust_path, "crate::vello_cpu::kurbo::affine::Affine");
    }

    #[test]
    fn routed_reexport_path_chooses_the_owner_without_config() {
        let mut rect = item("Rect", &["geometry", "Rect"], false);
        rect.rust_def_path = vec![
            "$external".to_string(),
            "kurbo".to_string(),
            "geometry".to_string(),
            "Rect".to_string(),
        ];
        rect.routed_path = vec![
            "vello_cpu".to_string(),
            "kurbo".to_string(),
            "Rect".to_string(),
        ];
        let crates = BTreeMap::from([
            ("scene".to_string(), "scene".to_string()),
            ("vello_cpu".to_string(), "vello_cpu".to_string()),
        ]);
        let items = BTreeMap::from([("vello_cpu".to_string(), vec![rect])]);
        let registry = WorkspaceRegistry::build(&items, &BTreeMap::new(), &crates, &BTreeMap::new());
        let path = vec!["kurbo".to_string(), "geometry".to_string(), "Rect".to_string()];
        let resolved = registry.resolve_named("scene", &path).unwrap();
        assert_eq!(resolved.owner_module, "vello_cpu");
        assert_eq!(resolved.rust_path, "crate::vello_cpu::kurbo::Rect");
        assert_eq!(resolved.canonical_name, "KurboRect");
    }

    #[test]
    fn config_opaque_paths_choose_the_owner_for_shape_identical_externals() {
        let mut widget = item("Widget", &["extmod", "Widget"], false);
        widget.rust_def_path = vec![
            "$external".to_string(),
            "ext".to_string(),
            "extmod".to_string(),
            "Widget".to_string(),
        ];
        let crates = BTreeMap::from([
            ("borrower".to_string(), "borrower".to_string()),
            ("owner".to_string(), "owner".to_string()),
        ]);
        let items = BTreeMap::from([
            ("borrower".to_string(), vec![widget.clone()]),
            ("owner".to_string(), vec![widget]),
        ]);
        let config = BTreeMap::from([(
            "owner".to_string(),
            BTreeMap::from([("Widget".to_string(), "crate::owner::ext::Widget".to_string())]),
        )]);
        let mut registry = WorkspaceRegistry::build(&items, &BTreeMap::new(), &crates, &config);
        let path = vec!["ext".to_string(), "extmod".to_string(), "Widget".to_string()];
        let resolved = registry.resolve_named("borrower", &path).unwrap();
        assert_eq!(resolved.canonical_name, "ExtWidget");
        assert_eq!(resolved.owner_module, "owner");
        assert_eq!(resolved.rust_path, "crate::owner::ext::Widget");
        let borrowed = registry.borrow("borrower", &path).unwrap();
        assert_eq!(borrowed, "ExtWidget");
        assert_eq!(
            registry.borrowed_externals("borrower").get("ExtWidget").unwrap(),
            "crate::owner::ext::Widget"
        );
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
        let mut registry = WorkspaceRegistry::build(&items, &BTreeMap::new(), &crate_map(), &BTreeMap::new());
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

        let mut opaque = WorkspaceRegistry::build(&items, &BTreeMap::new(), &crate_map(), &BTreeMap::new());
        assert_eq!(opaque.borrow("beta", &path).as_deref(), Some("AlphaEvent"));
        let entry = opaque.borrowed_entries("beta").into_iter()
            .find(|entry| entry.name == "AlphaEvent").unwrap();
        assert!(entry.is_enum && !entry.is_value, "{entry:?}");
        assert!(opaque.borrowed_externals("beta").contains_key("AlphaEvent"));

        let mut shared = WorkspaceRegistry::build(&items, &BTreeMap::new(), &crate_map(), &BTreeMap::new());
        shared.mark_value_enums("alpha", &BTreeSet::from(["Event".to_string()]));
        assert_eq!(shared.borrow("beta", &path).as_deref(), Some("AlphaEvent"));
        let entry = shared.borrowed_entries("beta").into_iter()
            .find(|entry| entry.name == "AlphaEvent").unwrap();
        assert!(entry.is_enum && entry.is_value, "{entry:?}");
        assert!(shared.borrowed_externals("beta").is_empty());
    }

    #[test]
    fn local_enum_names_borrow_the_owner_canonical_name() {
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
        let mut registry = WorkspaceRegistry::build(&items, &BTreeMap::new(), &crate_map(), &BTreeMap::new());
        registry.mark_value_enums("alpha", &BTreeSet::from(["Event".to_string()]));
        let mut beta_items = vec![RustItem {
            name: "raw".to_string(),
            path: vec!["Event".to_string()],
            rust_def_path: vec![
                "$external".to_string(),
                "alpha".to_string(),
                "Event".to_string(),
            ],
            kind: RustItemKind::Method,
            reachable: true,
            typed_signature: Some(FnSig {
                params: Vec::new(),
                result: Some(RnxTy::Named {
                    path: vec!["Event".to_string()],
                    args: Vec::new(),
                }),
            }),
            ..Default::default()
        }];
        let substitutions = registry.collect_borrows("beta", &beta_items);
        apply_substitutions(&mut beta_items, &substitutions);
        let sig = beta_items[0].typed_signature.as_ref().unwrap();
        assert_eq!(sig.result.as_ref().unwrap().ty_text(), "AlphaEvent");
        let entry = registry.borrowed_entries("beta").into_iter()
            .find(|entry| entry.name == "AlphaEvent").unwrap();
        assert!(entry.is_enum && entry.is_value, "{entry:?}");
    }

    #[test]
    fn value_structs_borrow_the_owner_canonical_name_without_becoming_opaques() {
        let items = BTreeMap::from([(
            "alpha".to_string(),
            vec![item("Box", &["Box"], true)],
        )]);
        let mut registry = WorkspaceRegistry::build(&items, &BTreeMap::new(), &crate_map(), &BTreeMap::new());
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
        let mut registry = WorkspaceRegistry::build(&items, &BTreeMap::new(), &crate_map(), &BTreeMap::new());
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

    #[test]
    fn nested_struct_field_type_from_an_undeclared_crate_is_registered() {
        let mut settings = item("Settings", &["Settings"], true);
        settings.shape = Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: vec![
                ("level".to_string(), RnxTy::Named {
                    path: vec!["third".to_string(), "Level".to_string()],
                    args: Vec::new(),
                }),
                ("cause".to_string(), RnxTy::Named {
                    path: vec!["std".to_string(), "io".to_string(), "Error".to_string()],
                    args: Vec::new(),
                }),
            ],
            all_public: true,
        });
        let items = BTreeMap::from([("alpha".to_string(), vec![settings])]);
        let mut registry = WorkspaceRegistry::build(&items, &BTreeMap::new(), &crate_map(), &BTreeMap::new());
        let path = vec!["third".to_string(), "Level".to_string()];
        let resolved = registry.resolve_named("beta", &path).unwrap();
        assert_eq!(resolved.canonical_name, "ThirdLevel");
        assert_eq!(resolved.owner_module, "alpha");
        assert_eq!(resolved.rust_path, "crate::third::Level");
        let std_path = vec!["std".to_string(), "io".to_string(), "Error".to_string()];
        assert!(registry.resolve_named("beta", &std_path).is_none());
        assert_eq!(registry.borrow("beta", &path).as_deref(), Some("ThirdLevel"));
        assert_eq!(
            registry.borrowed_externals("beta").get("ThirdLevel").unwrap(),
            "crate::third::Level"
        );
    }

    #[test]
    fn crate_last_segment_index_disambiguates_and_rejects_ambiguity() {
        let items = BTreeMap::from([
            (
                "alpha".to_string(),
                vec![
                    item("Window", &["window", "Window"], false),
                    item("Widget", &["a", "Widget"], false),
                    item("Widget", &["b", "Widget"], false),
                ],
            ),
            (
                "beta".to_string(),
                vec![item("Window", &["window", "Window"], false)],
            ),
        ]);
        let registry = WorkspaceRegistry::build(&items, &BTreeMap::new(), &crate_map(), &BTreeMap::new());
        let unique = vec!["alpha".to_string(), "other".to_string(), "Window".to_string()];
        let resolved = registry.resolve_named("beta", &unique).unwrap();
        assert_eq!(resolved.canonical_name, "AlphaWindow");
        assert_eq!(resolved.rust_path, "crate::alpha::window::Window");
        let ambiguous = vec!["alpha".to_string(), "other".to_string(), "Widget".to_string()];
        assert!(registry.resolve_named("beta", &ambiguous).is_none());
    }

    #[test]
    fn owner_path_index_precedes_exact_entry_of_another_owner() {
        let items = BTreeMap::from([
            ("alpha".to_string(), vec![item("Window", &["Window"], false)]),
            (
                "beta".to_string(),
                vec![item("Window", &["alpha", "Window"], false)],
            ),
        ]);
        let registry = WorkspaceRegistry::build(&items, &BTreeMap::new(), &crate_map(), &BTreeMap::new());
        let path = vec!["alpha".to_string(), "Window".to_string()];
        let resolved = registry.resolve_named("beta", &path).unwrap();
        assert_eq!(resolved.canonical_name, "BetaWindow");
        assert_eq!(resolved.owner_module, "beta");
        let resolved = registry.resolve_named("gamma", &path).unwrap();
        assert_eq!(resolved.canonical_name, "AlphaWindow");
    }

    #[test]
    fn canonical_index_keeps_the_first_duplicate_and_falls_back_for_other_maps() {
        let ext_widget = |path: &[&str]| {
            let mut entry = item("Widget", path, false);
            entry.rust_def_path = vec![
                "$external".to_string(),
                "ext".to_string(),
                "Widget".to_string(),
            ];
            entry
        };
        let items = BTreeMap::from([
            ("alpha".to_string(), vec![ext_widget(&["Widget"])]),
            ("beta".to_string(), vec![ext_widget(&["other", "Widget"])]),
        ]);
        let registry = WorkspaceRegistry::build(&items, &BTreeMap::new(), &crate_map(), &BTreeMap::new());
        let (module, found) = registry.canonical_item("ExtWidget", &items).unwrap();
        assert_eq!(module, "alpha");
        assert_eq!(found.path, vec!["Widget".to_string()]);
        assert!(registry.canonical_item("MissingWidget", &items).is_none());
        let other_items = BTreeMap::from([("beta".to_string(), vec![ext_widget(&["other", "Widget"])])]);
        let (module, found) = registry.canonical_item("ExtWidget", &other_items).unwrap();
        assert_eq!(module, "beta");
        assert_eq!(found.path, vec!["other".to_string(), "Widget".to_string()]);
    }

    fn trait_def(name: &str) -> TraitDef {
        TraitDef { assoc_types: Vec::new(),
            crate_name: None,
            name: name.to_string(),
            path: vec![name.to_string()],
            rust_path: format!("crate::{name}"),
            type_params: Vec::new(),
            type_param_defaults: Vec::new(),
            lifetimes: 0,
            methods: Vec::new(),
            supertraits: Vec::new(),
            doc: String::new(),
        }
    }

    #[test]
    fn post_build_registration_updates_the_crate_last_index() {
        let mut registry = WorkspaceRegistry::default();
        registry.module_crates.insert("vello_cpu".to_string(), "vello_cpu".to_string());
        let registered = vec!["kurbo".to_string(), "affine".to_string(), "Affine".to_string()];
        assert_eq!(
            registry.register_external_path("vello_cpu", &registered).as_deref(),
            Some("KurboAffine")
        );
        let other = vec!["kurbo".to_string(), "geometry".to_string(), "Affine".to_string()];
        let resolved = registry.resolve_named("scene", &other).unwrap();
        assert_eq!(resolved.canonical_name, "KurboAffine");
        assert_eq!(resolved.rust_path, "crate::vello_cpu::kurbo::affine::Affine");
    }

    #[test]
    fn trait_name_index_deduplicates_within_a_crate_only() {
        let duplicated = trait_def("Handler");
        let traits = BTreeMap::from([(
            "alpha".to_string(),
            vec![duplicated.clone(), duplicated],
        )]);
        let registry = WorkspaceRegistry::build(&BTreeMap::new(), &traits, &crate_map(), &BTreeMap::new());
        let resolved = registry.resolve_trait("Handler").unwrap();
        assert_eq!(resolved.canonical_name, "AlphaHandler");
        assert!(registry.resolve_trait("Missing").is_none());

        let traits = BTreeMap::from([
            (
                "alpha".to_string(),
                vec![trait_def("Handler"), trait_def("Other")],
            ),
            ("beta".to_string(), vec![trait_def("Handler")]),
        ]);
        let registry = WorkspaceRegistry::build(&BTreeMap::new(), &traits, &crate_map(), &BTreeMap::new());
        assert!(registry.resolve_trait("Handler").is_none());
        let resolved = registry.resolve_trait("Other").unwrap();
        assert_eq!(resolved.canonical_name, "AlphaOther");
    }

    #[test]
    fn local_name_index_first_duplicate_wins_and_ambiguity_rejects() {
        let items = BTreeMap::from([(
            "alpha".to_string(),
            vec![
                item("Widget", &["a", "Widget"], false),
                item("Widget", &["b", "Widget"], false),
            ],
        )]);
        let mut registry = WorkspaceRegistry::build(&items, &BTreeMap::new(), &crate_map(), &BTreeMap::new());
        assert_eq!(registry.borrow_local_name("beta", "Widget").as_deref(), Some("AlphaWidget"));
        let borrowed = registry.borrowed_info("beta", "AlphaWidget").unwrap();
        assert_eq!(borrowed.rust_path, "crate::alpha::a::Widget");

        let items = BTreeMap::from([
            (
                "alpha".to_string(),
                vec![item("Widget", &["a", "Widget"], false)],
            ),
            (
                "beta".to_string(),
                vec![item("Widget", &["Widget"], false)],
            ),
        ]);
        let mut registry = WorkspaceRegistry::build(&items, &BTreeMap::new(), &crate_map(), &BTreeMap::new());
        assert_eq!(registry.borrow_local_name("gamma", "Widget"), None);
        assert!(registry.borrowed_entries("gamma").is_empty());

        let mut registry = WorkspaceRegistry::default();
        let path = vec!["ext".to_string(), "Gadget".to_string()];
        assert_eq!(
            registry.register_external_path("alpha", &path).as_deref(),
            Some("ExtGadget")
        );
        assert_eq!(registry.borrow_local_name("beta", "Gadget").as_deref(), Some("ExtGadget"));
    }

    #[test]
    fn payload_name_index_matches_by_canonical_or_local_name() {
        let items = BTreeMap::from([(
            "alpha".to_string(),
            vec![
                item("Widget", &["Widget"], false),
                item("Box", &["Box"], true),
            ],
        )]);
        let mut registry = WorkspaceRegistry::build(&items, &BTreeMap::new(), &crate_map(), &BTreeMap::new());
        assert_eq!(registry.borrow_payload_name("beta", "Widget").as_deref(), Some("AlphaWidget"));
        assert_eq!(registry.borrow_payload_name("gamma", "AlphaWidget").as_deref(), Some("AlphaWidget"));
        assert_eq!(registry.borrow_payload_name("beta", "Box"), None);
        assert!(!registry.borrowed_entries("beta").iter().any(|entry| entry.name == "AlphaBox"));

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
        let mut registry = WorkspaceRegistry::build(&items, &BTreeMap::new(), &crate_map(), &BTreeMap::new());
        assert_eq!(registry.borrow_payload_name("gamma", "Widget"), None);
        assert_eq!(registry.borrow_payload_name("gamma", "AlphaWidget").as_deref(), Some("AlphaWidget"));

        let items = BTreeMap::from([(
            "alpha".to_string(),
            vec![
                item("Widget", &["a", "Widget"], false),
                item("Widget", &["b", "Widget"], false),
            ],
        )]);
        let mut registry = WorkspaceRegistry::build(&items, &BTreeMap::new(), &crate_map(), &BTreeMap::new());
        assert_eq!(registry.borrow_payload_name("beta", "AlphaWidget").as_deref(), Some("AlphaWidget"));
        let borrowed = registry.borrowed_info("beta", "AlphaWidget").unwrap();
        assert_eq!(borrowed.rust_path, "crate::alpha::a::Widget");

        let mut registry = WorkspaceRegistry::default();
        let path = vec!["ext".to_string(), "Gadget".to_string()];
        assert_eq!(
            registry.register_external_path("alpha", &path).as_deref(),
            Some("ExtGadget")
        );
        assert_eq!(registry.borrow_payload_name("beta", "ExtGadget").as_deref(), Some("ExtGadget"));
        assert_eq!(registry.borrow_payload_name("gamma", "Gadget").as_deref(), Some("ExtGadget"));
    }

    #[test]
    fn different_path_index_covers_owned_and_borrowed_entries() {
        let items = BTreeMap::from([(
            "alpha".to_string(),
            vec![
                item("Limits", &["Limits"], true),
                item("Widget", &["Widget"], false),
            ],
        )]);
        let mut registry = WorkspaceRegistry::build(&items, &BTreeMap::new(), &crate_map(), &BTreeMap::new());
        let same = vec!["alpha".to_string(), "Limits".to_string()];
        assert!(!registry.has_local_type_with_different_path("alpha", "Limits", &same));
        let other = vec!["beta".to_string(), "Limits".to_string()];
        assert!(registry.has_local_type_with_different_path("alpha", "Limits", &other));
        assert!(!registry.has_local_type_with_different_path("beta", "Limits", &same));
        assert!(!registry.has_local_type_with_different_path("alpha", "Limits", &[]));

        let widget = vec!["alpha".to_string(), "Widget".to_string()];
        assert_eq!(registry.borrow("beta", &widget).as_deref(), Some("AlphaWidget"));
        assert!(!registry.has_local_type_with_different_path("beta", "Widget", &widget));
        let other_widget = vec![
            "alpha".to_string(),
            "other".to_string(),
            "Widget".to_string(),
        ];
        assert!(registry.has_local_type_with_different_path("beta", "Widget", &other_widget));

        let path = vec!["ext".to_string(), "Gadget".to_string()];
        assert_eq!(
            registry.register_external_path("alpha", &path).as_deref(),
            Some("ExtGadget")
        );
        assert!(!registry.has_local_type_with_different_path("alpha", "Gadget", &path));
        let other_gadget = vec![
            "ext".to_string(),
            "other".to_string(),
            "Gadget".to_string(),
        ];
        assert!(registry.has_local_type_with_different_path("alpha", "Gadget", &other_gadget));
        assert!(!registry.has_local_type_with_different_path("beta", "Gadget", &other_gadget));
    }
}

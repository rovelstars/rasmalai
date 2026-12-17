use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

type RustdocFileKey = (PathBuf, u64, i128);

struct CachedRustdocValue {
    len: usize,
    fingerprint: [u8; 32],
    // Retained so a fingerprint hit is verified by exact text equality before reuse.
    text: Arc<str>,
    value: Arc<Value>,
    files: Vec<RustdocFileKey>,
}

struct RustdocValueCache {
    entries: Vec<CachedRustdocValue>,
    total_len: usize,
}

const RUSTDOC_VALUE_CACHE_BYTES: usize = 64 * 1024 * 1024;
const RUSTDOC_VALUE_CACHE_ENTRIES: usize = 16;
const RUSTDOC_FINGERPRINT_SAMPLE: usize = 4096;

fn rustdoc_text_fingerprint(text: &str) -> [u8; 32] {
    let bytes = text.as_bytes();
    let mut hasher = crate::checksum::Sha256::new();
    hasher.update(&(bytes.len() as u64).to_le_bytes());
    let sample = RUSTDOC_FINGERPRINT_SAMPLE;
    hasher.update(&bytes[..bytes.len().min(sample)]);
    if bytes.len() > sample {
        let mid_start = (bytes.len() / 2).saturating_sub(sample / 2);
        let mid_end = mid_start.saturating_add(sample).min(bytes.len());
        hasher.update(&bytes[mid_start..mid_end]);
        hasher.update(&bytes[bytes.len() - sample..]);
    }
    hasher.finish()
}

fn rustdoc_file_key(path: &Path, metadata: &std::fs::Metadata) -> Option<RustdocFileKey> {
    let modified = metadata.modified().ok()?;
    let mtime_ns = match modified.duration_since(std::time::SystemTime::UNIX_EPOCH) {
        Ok(duration) => duration.as_nanos() as i128,
        Err(error) => -(error.duration().as_nanos() as i128),
    };
    Some((path.to_path_buf(), metadata.len(), mtime_ns))
}

impl RustdocValueCache {
    fn touch(&mut self, position: usize) {
        let entry = self.entries.remove(position);
        self.entries.push(entry);
    }

    fn last_value(&self) -> Option<Arc<Value>> {
        self.entries.last().map(|entry| entry.value.clone())
    }

    fn lookup_content(&mut self, fingerprint: [u8; 32], text: &str) -> Option<Arc<Value>> {
        let position = self.entries.iter().position(|entry| {
            entry.len == text.len() && entry.fingerprint == fingerprint && &*entry.text == text
        })?;
        self.touch(position);
        self.last_value()
    }

    fn lookup_file(&mut self, key: &RustdocFileKey, text: &str) -> Option<Arc<Value>> {
        let position = self
            .entries
            .iter()
            .position(|entry| entry.files.contains(key) && &*entry.text == text)?;
        self.touch(position);
        self.last_value()
    }

    fn lookup_file_identity(&mut self, key: &RustdocFileKey) -> Option<Arc<Value>> {
        let position = self
            .entries
            .iter()
            .position(|entry| entry.files.contains(key))?;
        self.touch(position);
        self.last_value()
    }

    fn attach_file(&mut self, fingerprint: [u8; 32], text: &str, key: RustdocFileKey) {
        let Some(position) = self.entries.iter().position(|entry| {
            entry.len == text.len() && entry.fingerprint == fingerprint && &*entry.text == text
        }) else {
            return;
        };
        if !self.entries[position].files.contains(&key) {
            for entry in &mut self.entries {
                entry.files.retain(|existing| existing != &key);
            }
            self.entries[position].files.push(key);
        }
        self.touch(position);
    }

    fn insert(
        &mut self,
        fingerprint: [u8; 32],
        text: Arc<str>,
        value: Arc<Value>,
        file: Option<RustdocFileKey>,
    ) -> Arc<Value> {
        if text.len() > RUSTDOC_VALUE_CACHE_BYTES {
            return value;
        }
        if let Some(position) = self.entries.iter().position(|entry| &*entry.text == &*text) {
            if let Some(key) = file {
                if !self.entries[position].files.contains(&key) {
                    for entry in &mut self.entries {
                        entry.files.retain(|existing| existing != &key);
                    }
                    self.entries[position].files.push(key);
                }
            }
            self.touch(position);
            return self.last_value().unwrap_or(value);
        }
        if let Some(key) = &file {
            for entry in &mut self.entries {
                entry.files.retain(|existing| existing != key);
            }
        }
        self.total_len += text.len();
        self.entries.push(CachedRustdocValue {
            len: text.len(),
            fingerprint,
            text,
            value: value.clone(),
            files: file.into_iter().collect(),
        });
        while self.entries.len() > RUSTDOC_VALUE_CACHE_ENTRIES
            || self.total_len > RUSTDOC_VALUE_CACHE_BYTES
        {
            let evicted = self.entries.remove(0);
            self.total_len -= evicted.len;
        }
        value
    }

    fn remove_matching(&mut self, value: &Arc<Value>) -> bool {
        let Some(position) = self
            .entries
            .iter()
            .position(|entry| Arc::ptr_eq(&entry.value, value))
        else {
            return false;
        };
        let evicted = self.entries.remove(position);
        self.total_len -= evicted.len;
        true
    }
}

static RUSTDOC_VALUE_CACHE: OnceLock<Mutex<RustdocValueCache>> = OnceLock::new();
static RUSTDOC_VALUE_PARSES: AtomicU64 = AtomicU64::new(0);

fn rustdoc_value_cache() -> &'static Mutex<RustdocValueCache> {
    RUSTDOC_VALUE_CACHE.get_or_init(|| {
        Mutex::new(RustdocValueCache {
            entries: Vec::new(),
            total_len: 0,
        })
    })
}

fn lock_rustdoc_value_cache() -> std::sync::MutexGuard<'static, RustdocValueCache> {
    rustdoc_value_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn parse_rustdoc_value(text: &str) -> Result<Arc<Value>, serde_json::Error> {
    RUSTDOC_VALUE_PARSES.fetch_add(1, Ordering::Relaxed);
    Ok(Arc::new(serde_json::from_str::<Value>(text)?))
}

fn cached_rustdoc_value(text: &str) -> Result<Arc<Value>, serde_json::Error> {
    let fingerprint = rustdoc_text_fingerprint(text);
    if let Some(value) = lock_rustdoc_value_cache().lookup_content(fingerprint, text) {
        return Ok(value);
    }
    let value = parse_rustdoc_value(text)?;
    Ok(lock_rustdoc_value_cache().insert(fingerprint, Arc::from(text), value, None))
}

fn cached_rustdoc_value_at_path(path: &Path, text: &str) -> Result<Arc<Value>, serde_json::Error> {
    let fingerprint = rustdoc_text_fingerprint(text);
    let key = std::fs::metadata(path)
        .ok()
        .and_then(|metadata| rustdoc_file_key(path, &metadata))
        .filter(|key| key.1 == text.len() as u64);
    if let Some(key) = &key {
        if let Some(value) = lock_rustdoc_value_cache().lookup_file(key, text) {
            return Ok(value);
        }
    }
    let content_hit = lock_rustdoc_value_cache().lookup_content(fingerprint, text);
    if let Some(value) = content_hit {
        if let Some(key) = key {
            lock_rustdoc_value_cache().attach_file(fingerprint, text, key);
        }
        return Ok(value);
    }
    let value = parse_rustdoc_value(text)?;
    Ok(lock_rustdoc_value_cache().insert(fingerprint, Arc::from(text), value, key))
}

fn cached_rustdoc_value_file(path: &Path) -> Result<Arc<Value>, String> {
    let before_metadata = std::fs::metadata(path)
        .map_err(|error| format!("cannot read rustdoc JSON `{}`: {error}", path.display()))?;
    let before = rustdoc_file_key(path, &before_metadata);
    if let Some(key) = &before {
        if let Some(value) = lock_rustdoc_value_cache().lookup_file_identity(key) {
            return Ok(value);
        }
    }
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("cannot read rustdoc JSON `{}`: {error}", path.display()))?;
    let after = std::fs::metadata(path)
        .ok()
        .and_then(|metadata| rustdoc_file_key(path, &metadata));
    let key = match (&before, &after) {
        (Some(before), Some(after)) if before == after && text.len() as u64 == before.1 => {
            Some(before.clone())
        }
        _ => None,
    };
    let fingerprint = rustdoc_text_fingerprint(&text);
    if let Some(key) = &key {
        if let Some(value) = lock_rustdoc_value_cache().lookup_file(key, &text) {
            return Ok(value);
        }
    }
    let content_hit = lock_rustdoc_value_cache().lookup_content(fingerprint, &text);
    if let Some(value) = content_hit {
        if let Some(key) = key {
            lock_rustdoc_value_cache().attach_file(fingerprint, &text, key);
        }
        return Ok(value);
    }
    let value =
        parse_rustdoc_value(&text).map_err(|error| format!("invalid rustdoc JSON: {error}"))?;
    Ok(lock_rustdoc_value_cache().insert(fingerprint, Arc::from(text.as_str()), value, key))
}

pub fn rustdoc_value_cached(text: &str) -> Result<Arc<Value>, String> {
    cached_rustdoc_value(text).map_err(|error| format!("invalid rustdoc JSON: {error}"))
}

pub fn rustdoc_value_cached_at_path(path: &Path, text: &str) -> Result<Arc<Value>, String> {
    cached_rustdoc_value_at_path(path, text)
        .map_err(|error| format!("invalid rustdoc JSON: {error}"))
}

pub fn rustdoc_value_cached_file(path: &Path) -> Result<Arc<Value>, String> {
    cached_rustdoc_value_file(path)
}

struct ResolvedRustdocSlot {
    source: Arc<Value>,
    external: Option<Arc<Value>>,
    fully: Option<(Arc<Value>, Arc<BTreeMap<String, Vec<String>>>, Arc<BTreeMap<String, Vec<String>>>, bool)>,
}

static RESOLVED_RUSTDOC_SLOT: OnceLock<Mutex<Option<ResolvedRustdocSlot>>> = OnceLock::new();

fn lock_resolved_rustdoc_slot() -> std::sync::MutexGuard<'static, Option<ResolvedRustdocSlot>> {
    RESOLVED_RUSTDOC_SLOT
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn clear_resolved_rustdoc_slot() {
    *lock_resolved_rustdoc_slot() = None;
}

fn drop_slot_other_variant(source: &Arc<Value>, keep_fully: bool) {
    let mut slot = lock_resolved_rustdoc_slot();
    if let Some(existing) = slot.as_mut() {
        if Arc::ptr_eq(&existing.source, source) {
            if keep_fully {
                existing.external = None;
            } else {
                existing.fully = None;
            }
        }
    }
}

fn store_slot_external(source: &Arc<Value>, resolved: &Arc<Value>) {
    let mut slot = lock_resolved_rustdoc_slot();
    match slot.as_mut() {
        Some(existing) if Arc::ptr_eq(&existing.source, source) => {
            existing.external = Some(resolved.clone());
            existing.fully = None;
        }
        _ => {
            *slot = Some(ResolvedRustdocSlot {
                source: source.clone(),
                external: Some(resolved.clone()),
                fully: None,
            });
        }
    }
}

fn store_slot_fully(
    source: &Arc<Value>,
    fully: &(Arc<Value>, Arc<BTreeMap<String, Vec<String>>>, Arc<BTreeMap<String, Vec<String>>>, bool),
) {
    let mut slot = lock_resolved_rustdoc_slot();
    match slot.as_mut() {
        Some(existing) if Arc::ptr_eq(&existing.source, source) => {
            existing.fully = Some(fully.clone());
            existing.external = None;
        }
        _ => {
            *slot = Some(ResolvedRustdocSlot {
                source: source.clone(),
                external: None,
                fully: Some(fully.clone()),
            });
        }
    }
}

fn external_resolved_value(source: &Arc<Value>) -> Arc<Value> {
    {
        let slot = lock_resolved_rustdoc_slot();
        if let Some(slot) = slot.as_ref().filter(|slot| Arc::ptr_eq(&slot.source, source)) {
            if let Some(resolved) = &slot.external {
                return resolved.clone();
            }
        }
    }
    let qualified = external_qualified_paths(source);
    if qualified.is_empty() {
        return source.clone();
    }
    drop_slot_other_variant(source, false);
    let mut root = (**source).clone();
    rewrite_resolved_paths(&mut root, &qualified);
    let resolved = Arc::new(root);
    store_slot_external(source, &resolved);
    resolved
}

fn fully_maps(
    root: &Value,
) -> Option<(BTreeMap<String, Vec<String>>, BTreeMap<String, Vec<String>>, bool, BTreeMap<String, String>)> {
    let index = root.get("index").and_then(Value::as_object)?;
    let root_value = root.get("root").unwrap_or(&Value::Null);
    let has_root = !root_value.is_null();
    let paths = collect_public_paths(index, root_value);
    let canonical = collect_canonical_paths(index, root_value, root.get("paths").and_then(Value::as_object));
    let mut qualified = external_qualified_paths(root);
    let root_id = root.get("root").and_then(id_of);
    qualified.extend(canonical.iter().filter(|(id, _)| root_id.as_deref() != Some(id.as_str())).filter_map(
        |(id, cparts)| {
            let parts = paths.get(id).filter(|p| !p.is_empty()).unwrap_or(cparts);
            (!parts.is_empty()).then(|| (id.clone(), parts.join("::")))
        },
    ));
    Some((paths, canonical, has_root, qualified))
}

fn fully_resolved_value(
    source: &Arc<Value>,
) -> Option<(Arc<Value>, Arc<BTreeMap<String, Vec<String>>>, Arc<BTreeMap<String, Vec<String>>>, bool)> {
    {
        let slot = lock_resolved_rustdoc_slot();
        if let Some(slot) = slot.as_ref().filter(|slot| Arc::ptr_eq(&slot.source, source)) {
            if let Some(fully) = &slot.fully {
                return Some(fully.clone());
            }
        }
    }
    if source.get("index").and_then(Value::as_object).is_none() {
        return None;
    }
    let (paths, canonical, has_root, qualified) = fully_maps(source)?;
    if qualified.is_empty() {
        let fully = (source.clone(), Arc::new(paths), Arc::new(canonical), has_root);
        store_slot_fully(source, &fully);
        return Some(fully);
    }
    drop_slot_other_variant(source, true);
    let mut root = (**source).clone();
    rewrite_resolved_paths(&mut root, &qualified);
    let fully = (Arc::new(root), Arc::new(paths), Arc::new(canonical), has_root);
    store_slot_fully(source, &fully);
    Some(fully)
}

enum RootValue {
    Owned(Value),
    Shared(Arc<Value>),
}

impl RootValue {
    fn as_value(&self) -> &Value {
        match self {
            RootValue::Owned(value) => value,
            RootValue::Shared(value) => value,
        }
    }
}

fn take_source_root(text: &str) -> Result<RootValue, serde_json::Error> {
    let cached = cached_rustdoc_value(text)?;
    // Dropping the whole slot also frees a stale resolved DOM from an earlier
    // crate, which would otherwise sit beside this crate's only DOM.
    clear_resolved_rustdoc_slot();
    lock_rustdoc_value_cache().remove_matching(&cached);
    match Arc::try_unwrap(cached) {
        Ok(value) => Ok(RootValue::Owned(value)),
        Err(shared) => {
            let fingerprint = rustdoc_text_fingerprint(text);
            lock_rustdoc_value_cache().insert(fingerprint, Arc::from(text), shared.clone(), None);
            Ok(RootValue::Shared(shared))
        }
    }
}

fn prune_resolved_aux(root: &mut Value) {
    if let Value::Object(map) = root {
        map.remove("paths");
        map.remove("external_crates");
    }
}

fn external_resolved_root(text: &str) -> Result<RootValue, serde_json::Error> {
    match take_source_root(text)? {
        RootValue::Owned(mut root) => {
            resolve_external_type_paths(&mut root);
            prune_resolved_aux(&mut root);
            Ok(RootValue::Owned(root))
        }
        RootValue::Shared(source) => Ok(RootValue::Shared(external_resolved_value(&source))),
    }
}

fn fully_resolved_root(
    text: &str,
) -> Result<
    Option<(RootValue, Arc<BTreeMap<String, Vec<String>>>, Arc<BTreeMap<String, Vec<String>>>, bool)>,
    serde_json::Error,
> {
    match take_source_root(text)? {
        RootValue::Owned(mut root) => {
            let Some((paths, canonical, has_root, qualified)) = fully_maps(&root) else {
                return Ok(None);
            };
            if !qualified.is_empty() {
                rewrite_resolved_paths(&mut root, &qualified);
            }
            prune_resolved_aux(&mut root);
            Ok(Some((RootValue::Owned(root), Arc::new(paths), Arc::new(canonical), has_root)))
        }
        RootValue::Shared(source) => Ok(fully_resolved_value(&source)
            .map(|(root, paths, canonical, has_root)| (RootValue::Shared(root), paths, canonical, has_root))),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RustItemKind {
    #[default]
    Function,
    Method,
    Struct,
    Enum,
    Trait,
    Constant,
    TypeAlias,
    Module,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CallbackKind {
    Fn,
    FnMut,
    FnOnce,
    ExternC,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TraitSetKind {
    Impl,
    Dyn,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct TraitBound {
    pub path: Vec<String>,
    pub args: Vec<RnxTy>,
}

impl TraitBound {
    pub fn short_name(&self) -> String {
        self.path.last().cloned().unwrap_or_default()
    }
    pub fn key_text(&self) -> String {
        let args = self.args.iter().map(RnxTy::ty_text).collect::<Vec<_>>().join(", ");
        if args.is_empty() { self.path.join("::") } else { format!("{}<{args}>", self.path.join("::")) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum RnxTy {
    I8,
    I16,
    I32,
    I64,
    Isize,
    U8,
    U16,
    U32,
    U64,
    Usize,
    Bool,
    F32,
    F64,
    Char,
    Str,
    Unit,
    Never,
    Slice(Box<RnxTy>),
    Array(Box<RnxTy>, usize),
    Vec(Box<RnxTy>),
    Option(Box<RnxTy>),
    Result(Box<RnxTy>, Box<RnxTy>),
    Tuple(Vec<RnxTy>),
    Ref { mutable: bool, inner: Box<RnxTy> },
    Ptr { mutable: bool, inner: Box<RnxTy> },
    Future(Box<RnxTy>),
    Iterator(Box<RnxTy>),
    Callback { kind: CallbackKind, inputs: Vec<RnxTy>, output: Option<Box<RnxTy>> },
    Named { path: Vec<String>, args: Vec<RnxTy> },
    Assoc { self_ty: Box<RnxTy>, trait_path: Vec<String>, trait_args: Vec<RnxTy>, name: String, args: Vec<RnxTy> },
    ImplTrait {
        kind: TraitSetKind,
        trait_name: String,
        traits: Vec<TraitBound>,
        auto_traits: Vec<String>,
        lifetime: Option<String>,
        target: Box<RnxTy>,
    },
    Unsupported(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FnSig {
    pub params: Vec<(String, RnxTy)>,
    pub result: Option<RnxTy>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeShape {
    Struct {
        type_params: Vec<String>,
        fields: Vec<(String, RnxTy)>,
        all_public: bool,
    },
    BitFlags {
        type_params: Vec<String>,
        bits: RnxTy,
        flags: Vec<String>,
    },
    Enum {
        type_params: Vec<String>,
        variants: Vec<(String, Vec<RnxTy>)>,
        field_names: BTreeMap<String, Vec<String>>,
    },
}

fn generic_params(params: Option<&Vec<Value>>) -> (Vec<String>, usize, bool) {
    let mut names = Vec::new();
    let mut lifetimes = 0;
    let mut unsupported = false;
    for param in params.into_iter().flatten() {
        let name = param
            .get("name")
            .and_then(Value::as_str)
            .or_else(|| param.get("type").and_then(Value::as_str))
            .unwrap_or("");
        let is_lifetime = param.get("kind").and_then(|kind| kind.get("lifetime")).is_some()
            || param.get("lifetime").is_some()
            || name.starts_with('\'');
        if is_lifetime {
            lifetimes += 1;
            continue;
        }
        let synthetic = param.get("kind").and_then(|kind| kind.get("type"))
            .and_then(|ty| ty.get("is_synthetic"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if synthetic {
            continue;
        }
        let is_type = param.get("kind").and_then(|kind| kind.get("type")).is_some()
            || param.get("type").is_some()
            || !name.is_empty();
        if is_type && !name.is_empty() {
            names.push(name.to_string());
        } else {
            unsupported = true;
        }
    }
    (names, lifetimes, unsupported)
}

fn shape_generic_params(value: &Value) -> (Vec<String>, usize) {
    let params = value
        .get("inner")
        .and_then(|inner| inner.get("struct").or_else(|| inner.get("enum")))
        .and_then(|def| def.get("generics"))
        .and_then(|generics| generics.get("params"))
        .and_then(Value::as_array);
    let (names, lifetimes, _) = generic_params(params);
    (names, lifetimes)
}

fn impl_generic_params(imp: &Value) -> (Vec<String>, usize, bool) {
    generic_params(
        imp.get("generics")
            .and_then(|generics| generics.get("params"))
            .and_then(Value::as_array),
    )
}

fn shape_param_defaults(
    value: &Value,
    aliases: &BTreeMap<String, (Vec<String>, RnxTy)>,
) -> BTreeMap<String, RnxTy> {
    let params = value
        .get("inner")
        .and_then(|inner| inner.get("struct").or_else(|| inner.get("enum")))
        .and_then(|def| def.get("generics"))
        .and_then(|generics| generics.get("params"))
        .and_then(Value::as_array);
    let mut out = BTreeMap::new();
    for param in params.into_iter().flatten() {
        let Some(name) = param.get("name").and_then(Value::as_str) else { continue };
        if name.starts_with('\'') {
            continue;
        }
        let kind_ty = param.get("kind").and_then(|kind| kind.get("type"));
        if kind_ty.is_none() && param.get("type").is_none() {
            continue;
        }
        if kind_ty
            .and_then(|ty| ty.get("is_synthetic"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            continue;
        }
        let Some(default) = kind_ty
            .and_then(|ty| ty.get("default"))
            .or_else(|| param.get("type").and_then(|ty| ty.get("default")))
        else {
            continue;
        };
        let mut ty = parse_ty(default);
        resolve_alias(&mut ty, aliases);
        if matches!(ty, RnxTy::Unsupported(_)) {
            continue;
        }
        out.insert(name.to_string(), ty);
    }
    out
}

pub fn type_param_defaults_by_item(text: &str) -> BTreeMap<String, BTreeMap<String, RnxTy>> {
    let Ok(resolved) = external_resolved_root(text) else {
        return BTreeMap::new();
    };
    let Some(index) = resolved.as_value().get("index").and_then(Value::as_object) else {
        return BTreeMap::new();
    };
    let aliases = type_aliases(index);
    index.values().filter_map(|value| {
        let name = value.get("name")?.as_str()?;
        let defaults = shape_param_defaults(value, &aliases);
        (!defaults.is_empty()).then_some((name.to_string(), defaults))
    }).collect()
}

pub fn apply_type_param_defaults(ty: &mut RnxTy, defaults: &BTreeMap<String, RnxTy>) {
    if defaults.is_empty() {
        return;
    }
    if let RnxTy::Named { path, args } = ty {
        if path.len() == 1 && args.is_empty() {
            if let Some(replacement) = defaults.get(&path[0]) {
                *ty = replacement.clone();
                return;
            }
        }
    }
    match ty {
        RnxTy::Named { args, .. } => for arg in args { apply_type_param_defaults(arg, defaults); },
        RnxTy::Slice(inner) | RnxTy::Vec(inner) | RnxTy::Option(inner) | RnxTy::Future(inner)
        | RnxTy::Iterator(inner) | RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } => {
            apply_type_param_defaults(inner, defaults);
        }
        RnxTy::Callback { inputs, output, .. } => {
            for ty in inputs { apply_type_param_defaults(ty, defaults); }
            if let Some(ty) = output { apply_type_param_defaults(ty, defaults); }
        }
        RnxTy::Array(inner, _) => apply_type_param_defaults(inner, defaults),
        RnxTy::Result(ok, err) => {
            apply_type_param_defaults(ok, defaults);
            apply_type_param_defaults(err, defaults);
        }
        RnxTy::Tuple(items) => for item in items { apply_type_param_defaults(item, defaults); },
        RnxTy::ImplTrait { traits, target, .. } => {
            for bound in traits.iter_mut() {
                for arg in bound.args.iter_mut() {
                    apply_type_param_defaults(arg, defaults);
                }
            }
            apply_type_param_defaults(target, defaults);
        }
        _ => {}
    }
}

pub(crate) struct BitflagsIndex {
    const_items_by_id: BTreeMap<String, BTreeSet<String>>,
    const_items_by_name: BTreeMap<String, BTreeSet<String>>,
    inherent_impls_by_id: BTreeMap<String, Vec<String>>,
    inherent_impls_by_name: BTreeMap<String, Vec<String>>,
    first_id_by_name: BTreeMap<String, String>,
}

impl BitflagsIndex {
    pub(crate) fn build(index: &serde_json::Map<String, Value>) -> Self {
        let mut built = Self {
            const_items_by_id: BTreeMap::new(),
            const_items_by_name: BTreeMap::new(),
            inherent_impls_by_id: BTreeMap::new(),
            inherent_impls_by_name: BTreeMap::new(),
            first_id_by_name: BTreeMap::new(),
        };
        for (key, value) in index.iter() {
            if let Some(name) = value.get("name").and_then(Value::as_str) {
                built.first_id_by_name.entry(name.to_string()).or_insert_with(|| key.clone());
            }
            let Some(imp) = value.get("inner").and_then(|inner| inner.get("impl")) else { continue };
            let target = imp.get("for").unwrap_or(&Value::Null);
            let target = target.get("resolved_path").unwrap_or(target);
            let item_ids: Vec<String> = imp.get("items").and_then(Value::as_array).into_iter().flatten().filter_map(id_of).collect();
            let inherent = imp.get("trait").is_none_or(Value::is_null);
            let impl_key = if inherent { value.get("id").and_then(id_of) } else { None };
            if let Some(target_id) = target.get("id").and_then(id_of) {
                built.const_items_by_id.entry(target_id.clone()).or_default().extend(item_ids);
                if let Some(impl_key) = impl_key {
                    built.inherent_impls_by_id.entry(target_id).or_default().push(impl_key);
                }
            } else {
                let mut names: Vec<String> = Vec::new();
                if let Some(last) = target.get("path").and_then(Value::as_str).map(|path| path.rsplit("::").next().unwrap_or("").to_string()) {
                    names.push(last);
                }
                if let Some(name) = target.get("name").and_then(Value::as_str) {
                    if !names.iter().any(|existing| existing == name) {
                        names.push(name.to_string());
                    }
                }
                for name in names {
                    built.const_items_by_name.entry(name.clone()).or_default().extend(item_ids.iter().cloned());
                    if let Some(impl_key) = &impl_key {
                        built.inherent_impls_by_name.entry(name).or_default().push(impl_key.clone());
                    }
                }
            }
        }
        built
    }

    fn const_item_ids(&self, id: &str, name: &str) -> BTreeSet<String> {
        let mut ids = self.const_items_by_id.get(id).cloned().unwrap_or_default();
        ids.extend(self.const_items_by_name.get(name).into_iter().flatten().cloned());
        ids
    }

    fn inherent_impl_keys(&self, id: &str, name: &str) -> BTreeSet<String> {
        let mut keys: BTreeSet<String> = self.inherent_impls_by_id.get(id).into_iter().flatten().cloned().collect();
        keys.extend(self.inherent_impls_by_name.get(name).into_iter().flatten().cloned());
        keys
    }

    fn first_id_for_name(&self, name: &str) -> Option<&str> {
        self.first_id_by_name.get(name).map(String::as_str)
    }
}

#[cfg(test)]
fn associated_const_names(
    index: &serde_json::Map<String, Value>,
    id: &str,
    name: &str,
) -> Vec<String> {
    associated_const_names_indexed(index, &BitflagsIndex::build(index), id, name)
}

fn associated_const_names_indexed(
    index: &serde_json::Map<String, Value>,
    impls: &BitflagsIndex,
    id: &str,
    name: &str,
) -> Vec<String> {
    let ids = impls.const_item_ids(id, name);
    let mut out = Vec::new();
    for id in ids {
        let Some(item) = index.get(&id) else { continue };
        if item.get("visibility").and_then(Value::as_str) != Some("public") {
            continue;
        }
        let inner = item.get("inner");
        if inner.and_then(|inner| inner.get("constant")).is_none()
            && inner.and_then(|inner| inner.get("assoc_const")).is_none()
        {
            continue;
        }
        let Some(flag) = item.get("name").and_then(Value::as_str) else { continue };
        if !flag.is_empty() {
            out.push(flag.to_string());
        }
    }
    out.sort();
    out
}

fn is_c_integer_name(name: &str) -> bool {
    matches!(
        name,
        "c_int" | "c_uint" | "c_short" | "c_ushort" | "c_long" | "c_ulong"
            | "c_longlong" | "c_ulonglong" | "c_char" | "c_schar" | "c_uchar"
    )
}

fn is_integer_ty(ty: &RnxTy) -> bool {
    if matches!(
        ty,
        RnxTy::I8 | RnxTy::I16 | RnxTy::I32 | RnxTy::I64 | RnxTy::Isize
            | RnxTy::U8 | RnxTy::U16 | RnxTy::U32 | RnxTy::U64 | RnxTy::Usize
    ) {
        return true;
    }
    let RnxTy::Named { path, args } = ty else { return false };
    if !args.is_empty() {
        return false;
    }
    let Some(last) = path.last().map(String::as_str) else { return false };
    if !is_c_integer_name(last) {
        return false;
    }
    match path.len() {
        1 => true,
        2 => path[0] == "libc" || path[0] == "ffi",
        3 => (path[0] == "std" || path[0] == "core") && path[1] == "ffi",
        4 => (path[0] == "std" || path[0] == "core") && path[1] == "os" && path[2] == "raw",
        _ => false,
    }
}

fn has_bitflags_methods(
    index: &serde_json::Map<String, Value>,
    impls: &BitflagsIndex,
    id: &str,
    name: &str,
) -> bool {
    let impl_keys = impls.inherent_impl_keys(id, name);
    let mut bits = false;
    let mut truncate = false;
    for key in impl_keys {
        let Some(imp) = index.get(&key).and_then(|v| v.get("inner")).and_then(|i| i.get("impl")) else { continue };
        for item_id in imp.get("items").and_then(Value::as_array).into_iter().flatten() {
            let Some(item) = item_id.as_str().and_then(|key| index.get(key)).or_else(|| id_of(item_id).and_then(|key| index.get(&key))) else { continue };
            if item.get("visibility").and_then(Value::as_str) != Some("public") {
                continue;
            }
            match item.get("name").and_then(Value::as_str) {
                Some("bits") => bits = true,
                Some("from_bits_truncate") => truncate = true,
                _ => {}
            }
        }
    }
    bits && truncate
}

fn behavioral_bitflags(
    index: &serde_json::Map<String, Value>,
    impls: &BitflagsIndex,
    id: &str,
    value: &Value,
    defaults: &BTreeMap<String, RnxTy>,
) -> Option<TypeShape> {
    let name = value.get("name").and_then(Value::as_str)?;
    let flags = associated_const_names_indexed(index, impls, id, name);
    if flags.is_empty() {
        return None;
    }
    let impl_keys = impls.inherent_impl_keys(id, name);
    let mut bits_ty = None;
    let mut has_truncate = false;
    for imp_key in impl_keys {
        let Some(imp) = index.get(&imp_key).and_then(|v| v.get("inner")).and_then(|i| i.get("impl")) else {
            continue;
        };
        for mid in imp.get("items").and_then(Value::as_array).into_iter().flatten() {
            let Some(mkey) = id_of(mid) else { continue };
            let Some(mitem) = index.get(&mkey) else { continue };
            if mitem.get("visibility").and_then(Value::as_str) != Some("public") {
                continue;
            }
            let Some(mname) = mitem.get("name").and_then(Value::as_str) else { continue };
            let Some(sig) = mitem.get("inner").and_then(|i| i.get("function")).and_then(|f| f.get("sig")) else {
                continue;
            };
            if mname == "bits" {
                let inputs = sig.get("inputs").and_then(Value::as_array);
                if inputs.is_some_and(|ins| ins.len() == 1) {
                    if let Some(out) = sig.get("output").map(parse_ty) {
                        let mut out = out;
                        apply_type_param_defaults(&mut out, defaults);
                        if is_integer_ty(&out) {
                            bits_ty = Some(out);
                        }
                    }
                }
            } else if mname == "from_bits_truncate" {
                let inputs = sig.get("inputs").and_then(Value::as_array);
                if inputs.is_some_and(|ins| ins.len() == 1) {
                    let returns_self = sig.get("output").is_some_and(|out| {
                        let parsed = parse_ty(out);
                        matches!(&parsed, RnxTy::Named { path, .. }
                            if path.last().map(String::as_str) == Some("Self")
                                || path.last().map(String::as_str) == Some(name))
                    });
                    if returns_self {
                        has_truncate = true;
                    }
                }
            }
        }
    }
    let bits = bits_ty?;
    if !has_truncate {
        return None;
    }
    Some(TypeShape::BitFlags {
        type_params: shape_generic_params(value).0,
        bits,
        flags,
    })
}

fn shape_of(
    id: &str,
    index: &serde_json::Map<String, Value>,
    impls: &BitflagsIndex,
    value: &Value,
    aliases: &BTreeMap<String, (Vec<String>, RnxTy)>,
) -> Option<TypeShape> {
    let inner = value.get("inner")?.as_object()?;
    let defaults = shape_param_defaults(value, aliases);
    if let Some(def) = inner.get("struct") {
        let plain = def.get("kind").and_then(|k| k.get("plain"));
        if plain.is_none() {
            if let Some(tuple) = def.get("kind").and_then(|k| k.get("tuple")).and_then(Value::as_array) {
                if let [field] = &tuple[..] {
                    if let Some(field_id) = id_of(field) {
                        let mut bits = index
                            .get(&field_id)
                            .and_then(|item| item.get("inner")?.get("struct_field").map(parse_ty));
                        if let Some(bits) = bits.as_mut() {
                            apply_type_param_defaults(bits, &defaults);
                            if is_integer_ty(bits)
                                && let Some(name) = value.get("name").and_then(Value::as_str)
                                && has_bitflags_methods(index, impls, id, name)
                            {
                                let flags = associated_const_names_indexed(index, impls, id, name);
                                if !flags.is_empty() {
                                    return Some(TypeShape::BitFlags {
                                        type_params: shape_generic_params(value).0,
                                        bits: bits.clone(),
                                        flags,
                                    });
                                }
                            }
                        }
                    }
                }
            }
            if let Some(bitflags) = behavioral_bitflags(index, impls, id, value, &defaults) {
                return Some(bitflags);
            }
            return Some(TypeShape::Struct {
                type_params: shape_generic_params(value).0,
                fields: Vec::new(),
                all_public: false,
            });
        }
        let stripped = plain
            .and_then(|p| p.get("has_stripped_fields").or_else(|| p.get("fields_stripped")))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let fields = plain
            .and_then(|p| p.get("fields"))
            .and_then(Value::as_array)?
            .iter()
            .filter_map(|id| {
                let item = index.get(&id_of(id)?)?;
                let name = item.get("name")?.as_str()?.to_string();
                let mut ty = item.get("inner")?.get("struct_field").map(parse_ty)?;
                apply_type_param_defaults(&mut ty, &defaults);
                let public = item.get("visibility").and_then(Value::as_str) == Some("public");
                Some((name, ty, public))
            })
            .collect::<Vec<_>>();
        let non_exhaustive = value.get("attrs").and_then(Value::as_array).is_some_and(|attrs| {
            attrs.iter().any(|attr| {
                attr.as_str().is_some_and(|s| s == "non_exhaustive" || s.contains("non_exhaustive"))
                    || attr.get("other").and_then(Value::as_str).is_some_and(|s| s.contains("non_exhaustive"))
            })
        });
        let all_public = !stripped && !non_exhaustive && fields.iter().all(|(_, _, public)| *public);
        if !all_public {
            if let Some(bitflags) = behavioral_bitflags(index, impls, id, value, &defaults) {
                return Some(bitflags);
            }
            return Some(TypeShape::Struct {
                type_params: shape_generic_params(value).0,
                fields: Vec::new(),
                all_public: false,
            });
        }
        return Some(TypeShape::Struct {
            type_params: shape_generic_params(value).0,
            fields: fields.into_iter().map(|(name, ty, _)| (name, ty)).collect(),
            all_public: true,
        });
    }
    if let Some(def) = inner.get("enum") {
        let mut field_names = BTreeMap::new();
        let variants = def
            .get("variants")
            .and_then(Value::as_array)?
            .iter()
            .filter_map(|id| {
                let item = index.get(&id_of(id)?)?;
                let name = item.get("name")?.as_str()?.to_string();
                let kind = item.get("inner")?.get("variant")?.get("kind")?;
                let (types, names) = if let Some(tuple) = kind.get("tuple").and_then(Value::as_array) {
                    let types = tuple.iter().filter_map(|fid| {
                        let mut ty = index.get(&id_of(fid)?).and_then(|f| f.get("inner")?.get("struct_field").map(parse_ty))?;
                        apply_type_param_defaults(&mut ty, &defaults);
                        Some(ty)
                    }).collect();
                    (types, Vec::new())
                } else if let Some(fields) = kind.get("struct").and_then(|s| s.get("fields")).and_then(Value::as_array) {
                    let mut types = Vec::new();
                    let mut names = Vec::new();
                    for fid in fields {
                        let field = index.get(&id_of(fid)?)?;
                        names.push(field.get("name")?.as_str()?.to_string());
                        let mut ty = field.get("inner")?.get("struct_field").map(parse_ty)?;
                        apply_type_param_defaults(&mut ty, &defaults);
                        types.push(ty);
                    }
                    (types, names)
                } else {
                    (Vec::new(), Vec::new())
                };
                if !names.is_empty() {
                    field_names.insert(name.clone(), names);
                }
                Some((name, types))
            })
            .collect();
        return Some(TypeShape::Enum { type_params: shape_generic_params(value).0, variants, field_names });
    }
    None
}

fn path_args(value: &Value) -> Vec<RnxTy> {
    value
        .get("args")
        .and_then(|a| a.get("angle_bracketed"))
        .and_then(|a| a.get("args"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|arg| arg.get("type").map(parse_ty))
        .collect()
}

fn concrete_range_bounds(args: &[RnxTy]) -> Option<RnxTy> {
    match args {
        [arg @ (RnxTy::I8
        | RnxTy::I16
        | RnxTy::I32
        | RnxTy::I64
        | RnxTy::Isize
        | RnxTy::U8
        | RnxTy::U16
        | RnxTy::U32
        | RnxTy::U64
        | RnxTy::Usize)] => Some(RnxTy::Named {
            path: vec!["std".to_string(), "ops".to_string(), "Range".to_string()],
            args: vec![arg.clone()],
        }),
        _ => None,
    }
}

fn named_path(value: &Value) -> Option<RnxTy> {
    if let Some(path) = value.get("path").and_then(Value::as_str)
        .or_else(|| value.get("resolved_path")?.get("path")?.as_str())
    {
        let segments: Vec<String> = path.split("::").map(str::to_string).collect();
        if !segments.is_empty() {
            return Some(RnxTy::Named { path: segments, args: Vec::new() });
        }
    }
    for bound in value.get("impl_trait").and_then(Value::as_array).into_iter().flatten() {
        if let Some(ty) = bound_trait(bound).and_then(named_path) {
            return Some(ty);
        }
    }
    for bound in dyn_bounds(value).into_iter().flatten() {
        if let Some(ty) = bound_trait(bound).and_then(named_path) {
            return Some(ty);
        }
    }
    None
}

fn opaque_callable_input(value: &Value) -> Option<RnxTy> {
    if let Some(reference) = value.get("borrowed_ref").or_else(|| value.get("ref")) {
        let inner = named_path(reference.get("type")?)?;
        let mutable = reference.get("is_mutable").and_then(Value::as_bool).unwrap_or(false)
            || reference.get("mutability").and_then(Value::as_str) == Some("mut");
        return Some(RnxTy::Ref { mutable, inner: Box::new(inner) });
    }
    named_path(value)
}

fn callable_args(trait_value: &Value) -> Option<(Vec<RnxTy>, Option<Box<RnxTy>>)> {
    let parenthesized = trait_value
        .get("args")?
        .get("parenthesized")?;
    let inputs = parenthesized
        .get("inputs")?
        .as_array()?
        .iter()
        .map(|value| {
            let ty = parse_ty(value);
            if matches!(ty, RnxTy::Unsupported(_))
                || (matches!(ty, RnxTy::ImplTrait { .. }) && value.get("dyn_trait").is_some())
            {
                opaque_callable_input(value)
            } else {
                Some(ty)
            }
        })
        .collect::<Option<Vec<_>>>()?;
    let output = match parenthesized.get("output")? {
        Value::Null => None,
        value => {
            let ty = parse_ty(value);
            if matches!(ty, RnxTy::Unsupported(_)) {
                return None;
            }
            Some(Box::new(ty))
        }
    };
    Some((inputs, output))
}

fn bound_trait(bound: &Value) -> Option<&Value> {
    bound.get("trait_bound")
        .and_then(|tb| tb.get("trait"))
        .or_else(|| bound.get("trait"))
}

fn trait_bound_from_value(bound: &Value) -> Option<TraitBound> {
    let trait_value = bound_trait(bound)?;
    let path = trait_value.get("path")?.as_str()?;
    let args: Vec<RnxTy> = trait_value.get("args")
        .and_then(|a| a.get("angle_bracketed"))
        .and_then(|a| a.get("args"))
        .and_then(Value::as_array)
        .map(|args| args.iter().filter_map(|arg| arg.get("type").map(parse_ty)).collect())
        .unwrap_or_default();
    Some(TraitBound {
        path: path.split("::").filter(|part| !part.is_empty()).map(str::to_string).collect(),
        args,
    })
}

pub fn canonical_trait_bounds(mut bounds: Vec<TraitBound>) -> Vec<TraitBound> {
    bounds.sort_by_key(|bound| bound.key_text());
    bounds.dedup();
    bounds
}

fn canonical_auto_traits(mut names: Vec<String>) -> Vec<String> {
    names.sort();
    names.dedup();
    names
}

fn auto_trait_names_of(bounds: &[&Value]) -> Vec<String> {
    canonical_auto_traits(
        bounds.iter()
            .filter(|bound| is_auto_trait_bound(bound))
            .filter_map(|bound| bound_trait(bound).and_then(|t| t.get("path")).and_then(Value::as_str))
            .map(|path| path.rsplit("::").next().unwrap_or(path).to_string())
            .collect(),
    )
}

fn dyn_lifetime_of(value: &Value) -> Option<String> {
    match value.get("dyn_trait")? {
        Value::Object(object) => object.get("lifetime").and_then(Value::as_str).map(str::to_string),
        Value::Array(bounds) => bounds.iter().find_map(|bound| {
            bound.get("outlives")
                .and_then(Value::as_str)
                .or_else(|| bound.get("outlives").and_then(|v| v.get("lifetime")).and_then(Value::as_str))
                .map(str::to_string)
        }),
        _ => None,
    }
}

fn dyn_bounds(value: &Value) -> Option<Vec<&Value>> {
    match value.get("dyn_trait")? {
        Value::Array(bounds) => Some(bounds.iter().collect()),
        Value::Object(object) => object.get("traits")?.as_array().map(|bounds| bounds.iter().collect()),
        _ => None,
    }
}

fn parse_callable_bound(bound: &Value) -> Option<RnxTy> {
    let trait_value = bound_trait(bound)?;
    let path = trait_value.get("path")?.as_str()?;
    let name = path.rsplit("::").next().unwrap_or(path);
    let kind = match name {
        "Fn" => CallbackKind::Fn,
        "FnMut" => CallbackKind::FnMut,
        "FnOnce" => CallbackKind::FnOnce,
        _ => return None,
    };
    let (inputs, output) = callable_args(trait_value)?;
    Some(RnxTy::Callback { kind, inputs, output })
}

fn dyn_callable_ty(value: &Value) -> Option<RnxTy> {
    let bounds = dyn_bounds(value)?;
    let mut callback = None;
    for bound in bounds {
        if bound_trait(bound).is_none() || is_auto_trait_bound(bound) {
            continue;
        }
        let Some(parsed) = parse_callable_bound(bound) else { return None; };
        if callback.is_some() {
            return None;
        }
        callback = Some(parsed);
    }
    callback
}

fn dyn_unsupported_ty(value: &Value) -> RnxTy {
    let names = dyn_trait_names(value);
    let description = if names.is_empty() {
        "trait object".to_string()
    } else {
        format!("trait object dyn {}", names.join(" + "))
    };
    RnxTy::Unsupported(format!("{description} has no concrete callable signature"))
}

fn dyn_single_trait_ty(value: &Value) -> Option<RnxTy> {
    let bounds = dyn_bounds(value)?;
    let auto_traits = auto_trait_names_of(&bounds);
    let mut traits: Vec<TraitBound> = bounds
        .iter()
        .filter(|bound| bound_trait(bound).is_some() && !is_auto_trait_bound(bound))
        .filter_map(|bound| trait_bound_from_value(bound))
        .collect();
    if traits.is_empty() {
        return None;
    }
    if traits.iter().any(|bound| matches!(bound.short_name().as_str(), "Fn" | "FnMut" | "FnOnce")) {
        return None;
    }
    traits = canonical_trait_bounds(traits);
    let trait_name = traits[0].short_name();
    Some(RnxTy::impl_trait(
        TraitSetKind::Dyn,
        traits,
        auto_traits,
        dyn_lifetime_of(value),
        Box::new(RnxTy::Named { path: vec![trait_name], args: Vec::new() }),
    ))
}

fn boxed_callable_ty(path: &Value) -> Option<RnxTy> {
    let name = path.get("path").and_then(Value::as_str)?;
    if name.rsplit("::").next() != Some("Box") {
        return None;
    }
    let args = path.get("args")?.get("angle_bracketed")?.get("args")?.as_array()?;
    let [arg] = args.as_slice() else { return None; };
    let inner = arg.get("type")?;
    if inner.get("dyn_trait").is_none() {
        return None;
    }
    if let Some(callback) = dyn_callable_ty(inner) {
        return Some(callback);
    }
    if let Some(trait_ty) = dyn_single_trait_ty(inner) {
        return Some(RnxTy::Named {
            path: vec!["Box".to_string()],
            args: vec![trait_ty],
        });
    }
    Some(dyn_unsupported_ty(inner))
}

fn dyn_trait_names(value: &Value) -> Vec<String> {
    dyn_bounds(value)
        .into_iter()
        .flatten()
        .filter(|bound| bound_trait(bound).is_some() && !is_auto_trait_bound(bound))
        .filter_map(|bound| {
            bound_trait(bound)?.get("path")?.as_str()
                .map(|path| path.rsplit("::").next().unwrap_or(path).to_string())
        })
        .collect()
}

fn parse_function_pointer(value: &Value) -> Option<RnxTy> {
    let pointer = value.get("function_pointer")?;
    let sig = pointer.get("sig")?;
    let header = pointer.get("header")?;
    if header.get("is_unsafe").and_then(Value::as_bool).unwrap_or(false)
        || header.get("is_async").and_then(Value::as_bool).unwrap_or(false)
        || header.get("is_const").and_then(Value::as_bool).unwrap_or(false)
        || sig.get("is_c_variadic").and_then(Value::as_bool).unwrap_or(false)
    {
        return Some(RnxTy::Unsupported("unsafe, const, async, or variadic function pointer".to_string()));
    }
    let abi = header.get("abi")?;
    let c_abi = abi.get("C").is_some();
    let inputs = sig
        .get("inputs")?
        .as_array()?
        .iter()
        .filter_map(|pair| pair.as_array().and_then(|entry| entry.get(1)).map(parse_ty))
        .collect::<Vec<_>>();
    if inputs.iter().any(|ty| matches!(ty, RnxTy::Unsupported(_))) {
        return Some(RnxTy::Unsupported("function pointer parameter does not lower".to_string()));
    }
    let output = match sig.get("output")? {
        Value::Null => None,
        value => {
            let ty = parse_ty(value);
            if matches!(ty, RnxTy::Unsupported(_)) {
                return Some(RnxTy::Unsupported("function pointer result does not lower".to_string()));
            }
            Some(Box::new(ty))
        }
    };
    if !c_abi {
        return Some(RnxTy::Unsupported("Rust ABI function pointer is not supported; use extern \"C\"".to_string()));
    }
    Some(RnxTy::Callback { kind: CallbackKind::ExternC, inputs, output })
}

fn is_auto_trait_bound(bound: &Value) -> bool {
    bound_trait(bound)
        .and_then(|t| t.get("path"))
        .and_then(Value::as_str)
        .is_some_and(|path| matches!(
            path.rsplit("::").next(),
            Some("Send" | "Sync" | "Unpin" | "RefUnwindSafe" | "UnwindSafe" | "WasmNotSend" | "WasmNotSendSync" | "MaybeSend" | "MaybeSync")
        ))
}

fn well_known_std_ty(full_path: &str, args: &[RnxTy]) -> Option<RnxTy> {
    if !full_path.starts_with("std::") && !full_path.starts_with("core::") && !full_path.starts_with("alloc::") {
        return None;
    }
    let name = full_path.rsplit("::").next().unwrap_or(full_path);
    if full_path.starts_with("core::ffi::primitives::") || full_path.starts_with("std::ffi::primitives::") {
        return Some(RnxTy::Named {
            path: vec!["std".to_string(), "ffi".to_string(), name.to_string()],
            args: Vec::new(),
        });
    }
    if name == "NonZero" {
        if let [arg] = args {
            let mapped = match arg {
                RnxTy::U8 => "NonZeroU8",
                RnxTy::U16 => "NonZeroU16",
                RnxTy::U32 => "NonZeroU32",
                RnxTy::U64 => "NonZeroU64",
                RnxTy::Usize => "NonZeroUsize",
                RnxTy::I8 => "NonZeroI8",
                RnxTy::I16 => "NonZeroI16",
                RnxTy::I32 => "NonZeroI32",
                RnxTy::I64 => "NonZeroI64",
                RnxTy::Isize => "NonZeroIsize",
                _ => return None,
            };
            return Some(RnxTy::Named {
                path: vec!["std".to_string(), "num".to_string(), mapped.to_string()],
                args: Vec::new(),
            });
        }
    }
    let path: &[&str] = match name {
        "Instant" => &["std", "time", "Instant"],
        "NonZeroU32" => &["std", "num", "NonZeroU32"],
        "NonZeroUsize" => &["std", "num", "NonZeroUsize"],
        "NonZeroIsize" => &["std", "num", "NonZeroIsize"],
        "NonNull" if args.iter().any(|arg| {
            matches!(arg, RnxTy::Named { path, .. } if path.last().map(String::as_str) == Some("c_void"))
        }) => &["std", "ptr", "NonNullCVoid"],
        _ => return None,
    };
    Some(RnxTy::Named { path: path.iter().map(|part| part.to_string()).collect(), args: Vec::new() })
}

fn parse_ty(value: &Value) -> RnxTy {
    if let Some(primitive) = value.get("primitive").and_then(Value::as_str) {
        return match primitive {
            "i8" => RnxTy::I8,
            "i16" => RnxTy::I16,
            "i32" => RnxTy::I32,
            "i64" => RnxTy::I64,
            "isize" => RnxTy::Isize,
            "u8" => RnxTy::U8,
            "u16" => RnxTy::U16,
            "u32" => RnxTy::U32,
            "u64" => RnxTy::U64,
            "usize" => RnxTy::Usize,
            "bool" => RnxTy::Bool,
            "f32" => RnxTy::F32,
            "f64" => RnxTy::F64,
            "char" => RnxTy::Char,
            "str" => RnxTy::Str,
            "never" => RnxTy::Never,
            other => RnxTy::Named { path: vec![other.to_string()], args: Vec::new() },
        };
    }
    if let Some(generic) = value.get("generic").and_then(Value::as_str) {
        return RnxTy::Named { path: vec![generic.to_string()], args: Vec::new() };
    }
    if let Some(path) = value.get("resolved_path") {
        let raw_name = path.get("path").and_then(Value::as_str).unwrap_or("_");
        let name = match raw_name {
            "std::collections::hash::map::HashMap" => "std::collections::HashMap",
            "std::collections::hash::set::HashSet" => "std::collections::HashSet",
            "core::mem::maybe_uninit::MaybeUninit" => "core::mem::MaybeUninit",
            "std::mem::maybe_uninit::MaybeUninit" => "std::mem::MaybeUninit",
            other => other,
        };
        let mut args = path_args(path);
        let last = name.rsplit("::").next().unwrap_or(name);
        if let Some(callback) = boxed_callable_ty(path) {
            return callback;
        }
        if let Some(well_known) = well_known_std_ty(name, &args) {
            return well_known;
        }
        if (last == "String" || last == "str") && args.is_empty() {
            return RnxTy::Named { path: vec!["String".to_string()], args: Vec::new() };
        }
        if last == "Vec" && args.len() == 1 {
            if let Some(inner) = args.pop() {
                return RnxTy::Vec(Box::new(inner));
            }
        }
        if last == "Option" && args.len() == 1 {
            if let Some(inner) = args.pop() {
                return RnxTy::Option(Box::new(inner));
            }
        }
        if last == "Result" && args.len() == 2 {
            if let (Some(err), Some(ok)) = (args.pop(), args.pop()) {
                return RnxTy::Result(Box::new(ok), Box::new(err));
            }
        }
        if last == "Result"
            && args.len() == 1
            && (name.ends_with("::io::Result") || name.ends_with("::io::error::Result"))
        {
            if let Some(ok) = args.pop() {
                return RnxTy::Result(
                    Box::new(ok),
                    Box::new(RnxTy::Named {
                        path: vec!["std".into(), "io".into(), "Error".into()],
                        args: Vec::new(),
                    }),
                );
            }
        }
        return RnxTy::Named { path: name.split("::").map(str::to_string).collect(), args };
    }
    if let Some(reference) = value.get("borrowed_ref") {
        let inner = reference.get("type").map(parse_ty).unwrap_or(RnxTy::Unsupported("ref".to_string()));
        let mutable = reference.get("is_mutable").and_then(Value::as_bool).unwrap_or(false);
        if matches!(inner, RnxTy::Str) {
            return RnxTy::Ref { mutable, inner: Box::new(RnxTy::Str) };
        }
        return RnxTy::Ref { mutable, inner: Box::new(inner) };
    }
    if let Some(qualified) = value.get("qualified_path") {
        let name = qualified.get("name").and_then(Value::as_str).unwrap_or("?").to_string();
        let self_ty = qualified.get("self_type").map(parse_ty).unwrap_or(RnxTy::Unsupported("unknown self type".into()));
        let (trait_path, trait_args) = match qualified.get("trait") {
            Some(trait_value) => {
                let path_text = trait_value.get("path").and_then(Value::as_str).unwrap_or("");
                (
                    path_text.split("::").map(str::to_string).collect::<Vec<_>>(),
                    path_args(trait_value),
                )
            }
            None => (Vec::new(), Vec::new()),
        };
        let args = qualified
            .get("args")
            .and_then(|a| a.get("angle_bracketed"))
            .and_then(|a| a.get("args"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|arg| arg.get("type").map(parse_ty))
            .collect::<Vec<_>>();
        return RnxTy::Assoc { self_ty: Box::new(self_ty), trait_path, trait_args, name, args };
    }
    if let Some(pointer) = value.get("raw_pointer") {
        let inner = pointer.get("type").map(parse_ty).unwrap_or(RnxTy::Unsupported("ptr".to_string()));
        let mutable = pointer.get("is_mutable").and_then(Value::as_bool)
            .unwrap_or_else(|| pointer.get("mutability").and_then(Value::as_str) == Some("mut"));
        return RnxTy::Ptr { mutable, inner: Box::new(inner) };
    }
    if let Some(inner) = value.get("slice") {
        return RnxTy::Slice(Box::new(parse_ty(inner)));
    }
    if let Some(tuple) = value.get("tuple").and_then(Value::as_array) {
        if tuple.is_empty() {
            return RnxTy::Unit;
        }
        return RnxTy::Tuple(tuple.iter().map(parse_ty).collect());
    }
    if let Some(array) = value.get("array") {
        let inner = array.get("type").map(parse_ty).unwrap_or(RnxTy::Unsupported("array".to_string()));
        let len = array.get("len").and_then(Value::as_str).and_then(|s| s.parse().ok()).unwrap_or(0);
        return RnxTy::Array(Box::new(inner), len);
    }
    if let Some(pointer) = value.get("function_pointer") {
        return parse_function_pointer(value).unwrap_or_else(|| {
            RnxTy::Unsupported(format!("unreadable function pointer: {pointer:?}"))
        });
    }
    if let Some(bounds) = value.get("impl_trait").and_then(Value::as_array) {
        let raw_bounds: Vec<&Value> = bounds.iter().collect();
        let auto_traits = auto_trait_names_of(&raw_bounds);
        let bounds: Vec<&Value> = bounds.iter()
            .filter(|bound| bound_trait(bound).is_some() && !is_auto_trait_bound(bound))
            .collect();
        let callbacks: Vec<&Value> = bounds.iter().copied().filter(|bound| {
            bound.get("trait_bound").and_then(|b| b.get("trait")).and_then(|t| t.get("path")).and_then(Value::as_str)
                .is_some_and(|path| {
                    let name = path.rsplit("::").next().unwrap_or(path);
                    matches!(name, "Fn" | "FnMut" | "FnOnce")
                })
        }).collect();
        if !callbacks.is_empty() {
            if bounds.len() != 1 {
                let names: Vec<String> = bounds.iter().map(|bound| {
                    bound.get("trait_bound").and_then(|b| b.get("trait")).and_then(|t| t.get("path")).and_then(Value::as_str)
                        .unwrap_or("?").to_string()
                }).collect();
                return RnxTy::Unsupported(format!("callback bound combined with other bounds {}", names.join(" + ")));
            }
            return parse_callable_bound(callbacks[0]).unwrap_or_else(|| {
                RnxTy::Unsupported("callback signature does not lower".to_string())
            });
        }
        let as_ref_str = bounds.iter().any(|bound| {
            let path = bound.get("trait_bound").and_then(|b| b.get("trait")).and_then(|t| t.get("path")).and_then(Value::as_str).unwrap_or("");
            let is_as_ref = path.rsplit("::").next() == Some("AsRef");
            let str_arg = bound.get("trait_bound").and_then(|b| b.get("trait")).and_then(|t| t.get("args"))
                .and_then(|a| a.get("angle_bracketed")).and_then(|a| a.get("args")).and_then(Value::as_array)
                .is_some_and(|args| args.iter().any(|arg| arg.get("type").map(parse_ty) == Some(RnxTy::Str)));
            is_as_ref && str_arg
        });
        if as_ref_str && bounds.len() == 1 {
            return RnxTy::Str;
        }
        let iterator_item = bounds.iter().find_map(|bound| {
            let tr = bound.get("trait_bound").and_then(|b| b.get("trait"))?;
            let path = tr.get("path").and_then(Value::as_str).unwrap_or("");
            let name = path.rsplit("::").next().unwrap_or(path);
            if !matches!(name, "Iterator" | "ExactSizeIterator" | "DoubleEndedIterator" | "FusedIterator") {
                return None;
            }
            let constraints = tr.get("args")
                .and_then(|a| a.get("angle_bracketed"))
                .and_then(|a| a.get("constraints"))
                .and_then(Value::as_array)?;
            let item = constraints.iter().find(|c| c.get("name").and_then(Value::as_str) == Some("Item"))?;
            let ty = item.get("binding")?.get("equality")?.get("type").map(parse_ty)?;
            if matches!(ty, RnxTy::Unsupported(_)) { return None; }
            Some(ty)
        });
        if let Some(item) = iterator_item {
            return RnxTy::Iterator(Box::new(item));
        }
        let into_iterator_item = bounds.iter().find_map(|bound| {
            let tr = bound.get("trait_bound").and_then(|b| b.get("trait"))?;
            let path = tr.get("path").and_then(Value::as_str).unwrap_or("");
            if path.rsplit("::").next() != Some("IntoIterator") {
                return None;
            }
            let constraints = tr.get("args")
                .and_then(|a| a.get("angle_bracketed"))
                .and_then(|a| a.get("constraints"))
                .and_then(Value::as_array)?;
            let item = constraints.iter().find(|c| c.get("name").and_then(Value::as_str) == Some("Item"))?;
            let ty = item.get("binding")?.get("equality")?.get("type").map(parse_ty)?;
            if matches!(ty, RnxTy::Unsupported(_)) { return None; }
            Some(ty)
        });
        if let Some(item) = into_iterator_item {
            return RnxTy::impl_trait(
                TraitSetKind::Impl,
                vec![TraitBound { path: vec!["IntoIterator".to_string()], args: Vec::new() }],
                auto_traits.clone(),
                None,
                Box::new(RnxTy::Vec(Box::new(item))),
            );
        }
        if bounds.len() == 1 {
            let bound = &bounds[0];
            let path = bound.get("trait_bound").and_then(|b| b.get("trait")).and_then(|t| t.get("path")).and_then(Value::as_str).unwrap_or("");
            let trait_name = path.rsplit("::").next().unwrap_or(path).to_string();
            let args = bound.get("trait_bound").and_then(|b| b.get("trait")).and_then(|t| t.get("args"))
                .and_then(|a| a.get("angle_bracketed")).and_then(|a| a.get("args")).and_then(Value::as_array);
            let arg_tys: Vec<RnxTy> = args.into_iter().flatten()
                .filter_map(|arg| arg.get("type").map(parse_ty))
                .collect();
            if trait_name == "Into" {
                if let Some(target) = arg_tys
                    .into_iter()
                    .next()
                    .filter(|target| !matches!(target, RnxTy::Unsupported(_)))
                {
                    return RnxTy::impl_trait(
                        TraitSetKind::Impl,
                        vec![TraitBound { path: vec![trait_name.clone()], args: vec![target.clone()] }],
                        auto_traits.clone(),
                        None,
                        Box::new(target),
                    );
                }
                return RnxTy::Unsupported(format!("impl {path} has no concrete type binding"));
            } else if trait_name == "RangeBounds" {
                if let Some(target) = concrete_range_bounds(&arg_tys) {
                    return RnxTy::impl_trait(
                        TraitSetKind::Impl,
                        vec![TraitBound { path: vec![trait_name.clone()], args: arg_tys.clone() }],
                        auto_traits.clone(),
                        None,
                        Box::new(target),
                    );
                }
            } else if trait_name == "ToString" {
                return RnxTy::impl_trait(
                    TraitSetKind::Impl,
                    vec![TraitBound { path: vec![trait_name.clone()], args: Vec::new() }],
                    auto_traits.clone(),
                    None,
                    Box::new(RnxTy::Named {
                        path: vec!["std".to_string(), "string".to_string(), "String".to_string()],
                        args: Vec::new(),
                    }),
                );
            } else if trait_name == "AsRef" {
                if let Some(arg) = arg_tys.first().cloned() {
                    let concrete = match &arg {
                        RnxTy::Str => Some(RnxTy::Named {
                            path: vec!["std".to_string(), "string".to_string(), "String".to_string()],
                            args: Vec::new(),
                        }),
                        RnxTy::Named { path, args } if args.is_empty() && path.last().map(String::as_str) == Some("Path") => {
                            Some(RnxTy::Named {
                                path: vec!["std".to_string(), "path".to_string(), "PathBuf".to_string()],
                                args: Vec::new(),
                            })
                        }
                        RnxTy::Slice(inner) if matches!(inner.as_ref(), RnxTy::U8) => Some(RnxTy::Vec(Box::new(RnxTy::U8))),
                        _ => None,
                    };
                    if let Some(target) = concrete {
                        return RnxTy::impl_trait(
                            TraitSetKind::Impl,
                            vec![TraitBound { path: vec![trait_name.clone()], args: arg_tys.clone() }],
                            auto_traits.clone(),
                            None,
                            Box::new(target),
                        );
                    }
                }
            }
            if trait_name == "RangeBounds" || trait_name == "Into" || trait_name == "AsRef" {
                return RnxTy::Unsupported(format!("impl {path} has no concrete type binding"));
            }
            let bound = TraitBound {
                path: path.split("::").filter(|part| !part.is_empty()).map(str::to_string).collect(),
                args: arg_tys,
            };
            return RnxTy::impl_trait(
                TraitSetKind::Impl,
                vec![bound],
                auto_traits.clone(),
                None,
                Box::new(RnxTy::Named { path: vec![trait_name], args: Vec::new() }),
            );
        }
        let names: Vec<String> = bounds.iter().map(|bound| {
            bound.get("trait_bound").and_then(|b| b.get("trait")).and_then(|t| t.get("path")).and_then(Value::as_str).unwrap_or("?").to_string()
        }).collect();
        if bounds.is_empty() {
            return RnxTy::Unsupported("impl trait bounds have no non-auto trait".to_string());
        }
        let has_special = bounds.iter().any(|bound| {
            let name = bound.get("trait_bound").and_then(|b| b.get("trait")).and_then(|t| t.get("path")).and_then(Value::as_str).unwrap_or("");
            matches!(name.rsplit("::").next(), Some("Into" | "RangeBounds" | "ToString" | "AsRef"))
        });
        if has_special {
            return RnxTy::Unsupported(format!("impl trait bounds {} have no concrete type binding", names.join(" + ")));
        }
        let traits = canonical_trait_bounds(
            bounds.iter().filter_map(|bound| trait_bound_from_value(bound)).collect(),
        );
        let first = traits.first().map(|bound| bound.short_name()).unwrap_or_default();
        return RnxTy::impl_trait(
            TraitSetKind::Impl,
            traits,
            auto_traits.clone(),
            None,
            Box::new(RnxTy::Named { path: vec![first], args: Vec::new() }),
        );
    }
    if value.get("dyn_trait").is_some() {
        if let Some(callback) = dyn_callable_ty(value) {
            return callback;
        }
        if let Some(trait_ty) = dyn_single_trait_ty(value) {
            return trait_ty;
        }
        return dyn_unsupported_ty(value);
    }
    RnxTy::Unsupported("unknown type".to_string())
}

fn valid_rust_param_ident(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else { return false; };
    if name == "_" {
        return false;
    }
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn boxed_callback_params(value: &Value) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Some(inputs) = value
        .get("inner")
        .and_then(|inner| inner.get("function"))
        .and_then(|function| function.get("sig"))
        .and_then(|sig| sig.get("inputs"))
        .and_then(Value::as_array)
    else {
        return out;
    };
    for (index, input) in inputs.iter().enumerate() {
        let Some(pair) = input.as_array() else { continue };
        let Some(raw) = pair.first().and_then(Value::as_str) else { continue };
        let Some(ty) = pair.get(1) else { continue };
        let is_boxed = ty
            .get("resolved_path")
            .and_then(boxed_callable_ty)
            .is_some_and(|parsed| matches!(parsed, RnxTy::Callback { .. }));
        if !is_boxed {
            continue;
        }
        let name = if raw == "self" || valid_rust_param_ident(raw) {
            raw.to_string()
        } else {
            format!("arg_{index}")
        };
        out.insert(name);
    }
    out
}

fn static_callback_params(value: &Value) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let function = value.get("inner").and_then(|inner| inner.get("function"));
    let Some(inputs) = function
        .and_then(|function| function.get("sig"))
        .and_then(|sig| sig.get("inputs"))
        .and_then(Value::as_array)
    else {
        return out;
    };
    let generics = function.and_then(|function| function.get("generics"));
    let generic_callbacks = callback_bounds(generics);
    for (index, input) in inputs.iter().enumerate() {
        let Some(pair) = input.as_array() else { continue };
        let Some(raw) = pair.first().and_then(Value::as_str) else { continue };
        let Some(ty) = pair.get(1) else { continue };
        let name = if raw == "self" || valid_rust_param_ident(raw) {
            raw.to_string()
        } else {
            format!("arg_{index}")
        };
        let generic_name = ty.get("generic").and_then(Value::as_str);
        let is_callback = matches!(
            parse_ty(ty),
            RnxTy::Callback { kind: CallbackKind::Fn | CallbackKind::FnMut | CallbackKind::FnOnce, .. }
        ) || generic_callbacks.contains_key(raw)
            || generic_name.is_some_and(|name| generic_callbacks.contains_key(name));
        if !is_callback {
            continue;
        }
        let bound_name = generic_name.unwrap_or(raw);
        let mut is_static = false;
        if let Some(bounds) = ty.get("impl_trait").and_then(Value::as_array) {
            is_static |= bounds.iter().any(|bound| {
                bound.get("outlives").and_then(Value::as_str) == Some("'static")
            });
        }
        if let Some(dyn_trait) = ty.get("dyn_trait") {
            is_static |= dyn_trait.get("lifetime").and_then(Value::as_str) == Some("'static");
        }
        if let Some(params) = generics
            .and_then(|generics| generics.get("params"))
            .and_then(Value::as_array)
        {
            for param in params {
                if param.get("name").and_then(Value::as_str) != Some(bound_name) {
                    continue;
                }
                let bounds = param
                    .get("kind")
                    .and_then(|kind| kind.get("type"))
                    .and_then(|ty| ty.get("bounds"))
                    .and_then(Value::as_array);
                is_static |= bounds.into_iter().flatten().any(|bound| {
                    bound.get("outlives").and_then(Value::as_str) == Some("'static")
                });
            }
        }
        if let Some(predicates) = generics
            .and_then(|generics| generics.get("where_predicates"))
            .and_then(Value::as_array)
        {
            for predicate in predicates {
                let target = predicate
                    .get("bound_predicate")
                    .and_then(|bound| bound.get("type"))
                    .and_then(|ty| ty.get("generic"))
                    .and_then(Value::as_str);
                if target != Some(bound_name) {
                    continue;
                }
                let bounds = predicate
                    .get("bound_predicate")
                    .and_then(|bound| bound.get("bounds"))
                    .and_then(Value::as_array);
                is_static |= bounds.into_iter().flatten().any(|bound| {
                    bound.get("outlives").and_then(Value::as_str) == Some("'static")
                });
            }
        }
        if is_static {
            out.insert(name);
        }
    }
    out
}

fn callback_retention(value: &Value) -> (BTreeSet<String>, BTreeSet<String>) {
    let boxed = boxed_callback_params(value);
    let mut persistent = boxed.clone();
    persistent.extend(static_callback_params(value));
    (boxed, persistent)
}

fn parse_impl_future_output(value: &Value) -> Option<&Value> {
    let bounds = value.get("impl_trait").and_then(Value::as_array)?;
    let mut output: Option<&Value> = None;
    for bound in bounds {
        if bound.get("outlives").is_some() || is_auto_trait_bound(bound) {
            continue;
        }
        let tr = bound.get("trait_bound").and_then(|b| b.get("trait"))?;
        let path = tr.get("path").and_then(Value::as_str).unwrap_or("");
        let name = path.rsplit("::").next().unwrap_or(path);
        if name == "Future" {
            let constraints = tr.get("args")
                .and_then(|a| a.get("angle_bracketed"))
                .and_then(|a| a.get("constraints"))
                .and_then(Value::as_array)?;
            let out = constraints.iter().find(|c| c.get("name").and_then(Value::as_str) == Some("Output"))?;
            output = out.get("binding")?.get("equality")?.get("type");
        } else if !matches!(name, "Send" | "Sync" | "WasmNotSend" | "WasmNotSendSync") {
            return None;
        }
    }
    output
}

fn typed_signature(value: &Value) -> Option<FnSig> {
    let function = value.get("inner")?.get("function")?;
    let sig = function.get("sig")?;
    let params = sig.get("inputs").and_then(Value::as_array)?.iter().enumerate().filter_map(|(index, input)| {
        let pair = input.as_array()?;
        let raw = pair.first()?.as_str()?;
        let name = if raw == "self" || valid_rust_param_ident(raw) {
            raw.to_string()
        } else {
            format!("arg_{index}")
        };
        let ty = pair.get(1).map(parse_ty)?;
        Some((name, ty))
    }).collect();
    let result = match sig.get("output") {
        Some(Value::Null) | None => None,
        Some(ty) => Some(parse_ty(parse_impl_future_output(ty).unwrap_or(ty))),
    };
    Some(FnSig { params, result })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RustItem {
    pub name: String,
    pub typed_signature: Option<FnSig>,
    pub shape: Option<TypeShape>,
    pub path: Vec<String>,
    pub owner: Option<String>,
    pub impl_trait: Option<String>,
    pub kind: RustItemKind,
    pub doc: String,
    pub signature: Option<String>,
    pub is_generic: bool,
    pub is_async: bool,
    pub type_params: Vec<String>,
    pub fn_type_params: Vec<String>,
    pub generic_lifetimes: usize,
    pub impl_bounds: Vec<(String, Vec<String>)>,
    pub callback_params: BTreeMap<String, RnxTy>,
    pub boxed_callback_params: BTreeSet<String>,
    pub persistent_callback_params: BTreeSet<String>,
    pub trait_bounds: BTreeMap<String, Vec<String>>,
    pub trait_bound_args: BTreeMap<(String, String), Vec<RnxTy>>,
    pub assoc_bindings: BTreeMap<(String, String, String), RnxTy>,
    pub trait_impls: Arc<BTreeSet<(String, String)>>,
    pub default_impl_paths: Arc<BTreeSet<String>>,
    pub trait_assoc_impls: Arc<BTreeMap<(String, String, String), String>>,
    pub deref_targets: BTreeSet<String>,
    pub forwarded_owner: Option<String>,
    pub alias_target: Option<String>,
    pub owner_args: Vec<String>,
    pub rust_def_path: Vec<String>,
    pub routed_path: Vec<String>,
    pub item_id: String,
    pub owner_id: Option<String>,
    pub reachable: bool,
}

impl Default for RustItem {
    fn default() -> Self {
        Self {
            name: String::new(),
            typed_signature: None,
            shape: None,
            path: Vec::new(),
            owner: None,
            impl_trait: None,
            kind: RustItemKind::Function,
            doc: String::new(),
            signature: None,
            is_generic: false,
            is_async: false,
            type_params: Vec::new(),
            fn_type_params: Vec::new(),
            generic_lifetimes: 0,
            impl_bounds: Vec::new(),
            callback_params: BTreeMap::new(),
            boxed_callback_params: BTreeSet::new(),
            persistent_callback_params: BTreeSet::new(),
            trait_bounds: BTreeMap::new(),
            trait_bound_args: BTreeMap::new(),
            assoc_bindings: BTreeMap::new(),
            trait_impls: Arc::new(BTreeSet::new()),
            default_impl_paths: Arc::new(BTreeSet::new()),
            trait_assoc_impls: Arc::new(BTreeMap::new()),
            deref_targets: BTreeSet::new(),
            forwarded_owner: None,
            alias_target: None,
            owner_args: Vec::new(),
            rust_def_path: Vec::new(),
            routed_path: Vec::new(),
            item_id: String::new(),
            owner_id: None,
            reachable: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ItemId {
    pub crate_name: String,
    pub path: Vec<String>,
    pub definition: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct AliasDef {
    pub params: Vec<String>,
    pub target: RnxTy,
}

#[derive(Debug, Clone, Default)]
pub struct ExternalModule {
    pub name: String,
    pub items: Vec<RustItem>,
    pub ids: BTreeMap<ItemId, usize>,
    pub by_short: BTreeMap<String, Vec<ItemId>>,
    pub aliases: BTreeMap<ItemId, AliasDef>,
    pub alias_by_short: BTreeMap<String, Vec<ItemId>>,
    pub defaults: BTreeMap<ItemId, Vec<String>>,
    pub used_args: BTreeSet<Vec<RnxTy>>,
}

pub type ExternalModules = BTreeMap<String, ExternalModule>;

pub fn promote_declared_bitflags(text: &str, names: &BTreeSet<String>, items: &mut [RustItem]) {
    if names.is_empty() {
        return;
    }
    let Ok(root) = cached_rustdoc_value(text) else { return; };
    promote_declared_bitflags_value(&root, names, items);
}

pub fn promote_declared_bitflags_value(root: &Value, names: &BTreeSet<String>, items: &mut [RustItem]) {
    if names.is_empty() {
        return;
    }
    let Some(index) = root.get("index").and_then(Value::as_object) else { return; };
    promote_declared_bitflags_indexed(index, &BitflagsIndex::build(index), names, items);
}

pub(crate) fn promote_declared_bitflags_indexed(
    index: &serde_json::Map<String, Value>,
    impls: &BitflagsIndex,
    names: &BTreeSet<String>,
    items: &mut [RustItem],
) {
    if names.is_empty() {
        return;
    }
    for item in items.iter_mut() {
        if !names.contains(&item.name) {
            continue;
        }
        let Some(TypeShape::Struct { type_params, .. }) = &item.shape else { continue; };
        let type_params = type_params.clone();
        let id = impls.first_id_for_name(&item.name);
        let flags = id
            .map(|id| associated_const_names_indexed(index, impls, id, &item.name))
            .unwrap_or_default();
        if flags.is_empty() {
            continue;
        }
        item.shape = Some(TypeShape::BitFlags {
            type_params,
            bits: RnxTy::U32,
            flags,
        });
    }
}

pub fn resolve_aliases_from_json(items: &mut [RustItem], declared_text: &str) {
    let Ok(root) = cached_rustdoc_value(declared_text) else { return; };
    resolve_aliases_from_value(items, &root);
}

pub type AliasMap = BTreeMap<String, (Vec<String>, RnxTy)>;

pub fn defined_type_names(items: &[RustItem]) -> BTreeSet<String> {
    items
        .iter()
        .filter(|item| item.owner.is_none() && (item.shape.is_some() || item.kind == RustItemKind::TypeAlias))
        .map(|item| item.name.clone())
        .collect()
}

pub fn resolve_item_aliases_from_map(item: &mut RustItem, aliases: &AliasMap, skip_names: &BTreeSet<String>) {
    if let Some(sig) = item.typed_signature.as_mut() {
        for (param_name, ty) in &mut sig.params {
            let was_cb = matches!(ty, RnxTy::Callback { .. });
            resolve_alias_except(ty, aliases, skip_names);
            if !was_cb
                && matches!(
                    ty,
                    RnxTy::Callback {
                        kind: CallbackKind::Fn | CallbackKind::FnMut | CallbackKind::FnOnce,
                        ..
                    }
                )
            {
                item.boxed_callback_params.insert(param_name.clone());
                item.persistent_callback_params.insert(param_name.clone());
            }
        }
        if let Some(ty) = sig.result.as_mut() {
            resolve_alias_except(ty, aliases, skip_names);
        }
    }
    for args in item.trait_bound_args.values_mut() {
        for ty in args {
            resolve_alias_except(ty, aliases, skip_names);
        }
    }
    for ty in item.assoc_bindings.values_mut() {
        resolve_alias_except(ty, aliases, skip_names);
    }
}

pub fn alias_map_from_value(root: &Value) -> AliasMap {
    let Some(index) = root.get("index").and_then(Value::as_object) else { return BTreeMap::new() };
    let root_value = root.get("root").unwrap_or(&Value::Null);
    let paths = collect_public_paths(index, root_value);
    let canonical = collect_canonical_paths(index, root_value, root.get("paths").and_then(Value::as_object));
    let mut aliases = type_aliases_with_paths(index, Some(&paths), Some(&canonical));
    let crate_name = root.get("root")
        .and_then(id_of)
        .and_then(|id| index.get(&id))
        .and_then(|item| item.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if !crate_name.is_empty() {
        let mut extra = BTreeMap::new();
        for (id, value) in index {
            if value.get("inner").and_then(|inner| inner.get("type_alias")).is_none() {
                continue;
            }
            let Some(name) = value.get("name").and_then(Value::as_str) else { continue };
            let Some(entry) = aliases.get(name).cloned() else { continue };
            extra.insert(format!("{crate_name}::{name}"), entry.clone());
            if let Some(parts) = canonical.get(id).filter(|p| !p.is_empty()) {
                extra.insert(format!("{crate_name}::{}", parts.join("::")), entry.clone());
            }
            if let Some(parts) = root.get("paths")
                .and_then(Value::as_object)
                .and_then(|map| map.get(id))
                .and_then(|entry| entry.get("path"))
                .and_then(Value::as_array)
            {
                let full: Vec<&str> = parts.iter().filter_map(Value::as_str).collect();
                if !full.is_empty() {
                    extra.insert(full.join("::"), entry);
                }
            }
        }
        aliases.extend(extra);
    }
    aliases
}

pub fn resolve_aliases_from_value(items: &mut [RustItem], root: &Value) {
    if root.get("index").and_then(Value::as_object).is_none() {
        return;
    }
    let aliases = alias_map_from_value(root);
    let skip_names = defined_type_names(items);
    for item in items.iter_mut() {
        resolve_item_aliases_from_map(item, &aliases, &skip_names);
    }
}

pub fn external_item_ids(text: &str) -> BTreeMap<String, ItemId> {
    let Ok(root) = cached_rustdoc_value(text) else { return BTreeMap::new(); };
    let Some(paths) = root.get("paths").and_then(Value::as_object) else { return BTreeMap::new(); };
    let Some(external) = root.get("external_crates").and_then(Value::as_object) else { return BTreeMap::new(); };
    let mut out = BTreeMap::new();
    for (id, entry) in paths {
        let Some(crate_id) = entry.get("crate_id").and_then(Value::as_u64) else { continue; };
        if crate_id == 0 {
            continue;
        }
        let Some(crate_name) = external
            .get(&crate_id.to_string())
            .and_then(|info| info.get("name"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        let Some(path) = entry.get("path").and_then(Value::as_array) else { continue; };
        let path: Vec<String> = path.iter().filter_map(Value::as_str).map(str::to_string).collect();
        if path.is_empty() {
            continue;
        }
        out.insert(id.clone(), ItemId {
            crate_name: crate_name.to_string(),
            path: path.clone(),
            definition: path,
        });
    }
    out
}

pub const EXTERNAL_PREFIX: &str = "$external";

pub fn mark_external_items(items: &mut [RustItem], crate_name: &str) {
    for item in items {
        if !item.item_id.is_empty() && !item.item_id.contains(':') {
            item.item_id = format!("{crate_name}:{}", item.item_id);
        }
        if let Some(oid) = item.owner_id.as_mut()
            && !oid.is_empty()
            && !oid.contains(':')
        {
            *oid = format!("{crate_name}:{oid}");
        }
        if item.rust_def_path.first().map(String::as_str) == Some(EXTERNAL_PREFIX) {
            continue;
        }
        item.rust_def_path.insert(0, crate_name.to_string());
        item.rust_def_path.insert(0, EXTERNAL_PREFIX.to_string());
    }
}

pub fn item_external_crate(item: &RustItem) -> Option<&str> {
    if item.rust_def_path.first().map(String::as_str) != Some(EXTERNAL_PREFIX) {
        return None;
    }
    item.rust_def_path.get(1).map(String::as_str)
}

pub fn referenced_external_values(text: &str) -> BTreeMap<String, BTreeMap<String, String>> {
    let Ok(root) = cached_rustdoc_value(text) else { return BTreeMap::new() };
    referenced_external_values_value(&root)
}

pub fn referenced_external_values_value(root: &Value) -> BTreeMap<String, BTreeMap<String, String>> {
    let Some(paths) = root.get("paths").and_then(Value::as_object) else { return BTreeMap::new(); };
    let Some(external) = root.get("external_crates").and_then(Value::as_object) else { return BTreeMap::new(); };
    let Some(index) = root.get("index").and_then(Value::as_object) else { return BTreeMap::new(); };
    let mut info_by_id: BTreeMap<String, (String, String, String, Vec<String>)> = BTreeMap::new();
    for (id, entry) in paths {
        let Some(crate_id) = entry.get("crate_id").and_then(Value::as_u64) else { continue; };
        if crate_id == 0 {
            continue;
        }
        let Some(kind) = entry.get("kind").and_then(Value::as_str) else { continue; };
        let Some(name) = external
            .get(&crate_id.to_string())
            .and_then(|info| info.get("name"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        let segments: Vec<String> = entry
            .get("path")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        let Some(short) = segments.last().cloned() else {
            continue;
        };
        info_by_id.insert(id.clone(), (kind.to_string(), name.to_string(), short, segments));
    }
    fn collect(value: &Value, ids: &mut BTreeSet<String>) {
        match value {
            Value::Object(map) => {
                if let Some(id) = map
                    .get("resolved_path")
                    .and_then(|path| path.get("id"))
                    .and_then(|id| id.as_u64().map(|n| n.to_string()).or_else(|| id.as_str().map(str::to_string)))
                {
                    ids.insert(id);
                }
                for child in map.values() {
                    collect(child, ids);
                }
            }
            Value::Array(items) => {
                for item in items {
                    collect(item, ids);
                }
            }
            _ => {}
        }
    }
    let mut referenced = BTreeSet::new();
    for item in index.values() {
        let visibility = item.get("visibility").and_then(Value::as_str);
        let handle_method = visibility == Some("default")
            && item.get("inner").and_then(|inner| inner.get("function")).is_some()
            && item.get("inner")
                .and_then(|inner| inner.get("function"))
                .and_then(|function| function.get("sig"))
                .and_then(|sig| sig.get("output"))
                .is_some_and(|output| {
                    let mut ids = BTreeSet::new();
                    collect(output, &mut ids);
                    ids.iter().any(|id| info_by_id.get(id).is_some_and(|(kind, _, _, _)| kind == "struct"))
                });
        if visibility != Some("public") && !handle_method {
            continue;
        }
        collect(item, &mut referenced);
    }
    let mut reexported: BTreeSet<(String, String)> = BTreeSet::new();
    let mut reexported_modules: Vec<Vec<String>> = Vec::new();
    let mut glob_crates: BTreeSet<String> = BTreeSet::new();
    for item in index.values() {
        if item.get("visibility").and_then(Value::as_str) != Some("public") {
            continue;
        }
        let Some(use_item) = item.get("inner").and_then(|inner| inner.get("use")).and_then(Value::as_object) else {
            continue;
        };
        let Some(target) = use_item
            .get("id")
            .and_then(|id| id.as_u64().map(|n| n.to_string()).or_else(|| id.as_str().map(str::to_string)))
        else {
            continue;
        };
        if use_item.get("is_glob").and_then(Value::as_bool).unwrap_or(false) {
            if let Some(crate_id) = paths.get(&target).and_then(|entry| entry.get("crate_id")).and_then(Value::as_u64) {
                if crate_id != 0 {
                    if let Some(name) = external
                        .get(&crate_id.to_string())
                        .and_then(|info| info.get("name"))
                        .and_then(Value::as_str)
                    {
                        glob_crates.insert(name.to_string());
                    }
                }
            }
            continue;
        }
        if let Some((kind, crate_name, short, segments)) = info_by_id.get(&target) {
            if kind == "module" && !segments.is_empty() {
                reexported_modules.push(segments.clone());
            } else {
                reexported.insert((crate_name.clone(), short.clone()));
            }
        }
    }
    let mut kinds_by_short: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for id in &referenced {
        if let Some((kind, _, short, _)) = info_by_id.get(id) {
            if kind == "enum" || kind == "struct" || kind == "type_alias" {
                kinds_by_short.entry(short.clone()).or_default().insert(kind.clone());
            }
        }
    }
    let mut out: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for id in &referenced {
        let Some((kind, crate_name, short, segments)) = info_by_id.get(id) else { continue; };
        if kind != "enum" && kind != "struct" && kind != "type_alias" {
            continue;
        }
        if kinds_by_short.get(short).map(|kinds| kinds.len() != 1).unwrap_or(true) {
            continue;
        }
        let via_module = reexported_modules.iter().any(|prefix| {
            segments.len() >= prefix.len() && segments[..prefix.len()] == prefix[..]
        });
        if !reexported.contains(&(crate_name.clone(), short.clone()))
            && !glob_crates.contains(crate_name)
            && !via_module
        {
            continue;
        }
        out.entry(crate_name.clone()).or_default().insert(short.clone(), kind.clone());
    }
    out
}

impl RnxTy {
    pub fn impl_trait(
        kind: TraitSetKind,
        traits: Vec<TraitBound>,
        auto_traits: Vec<String>,
        lifetime: Option<String>,
        target: Box<RnxTy>,
    ) -> RnxTy {
        let trait_name = traits.first().map(|bound| bound.short_name()).unwrap_or_default();
        RnxTy::ImplTrait { kind, trait_name, traits, auto_traits, lifetime, target }
    }

    pub fn trait_set_names(&self) -> Vec<String> {
        match self {
            RnxTy::ImplTrait { traits, trait_name, .. } if !traits.is_empty() => {
                traits.iter().map(|bound| bound.short_name()).collect()
            }
            RnxTy::ImplTrait { trait_name, .. } => vec![trait_name.clone()],
            _ => Vec::new(),
        }
    }

    pub fn ty_text(&self) -> String {
        match self {
            RnxTy::Named { path, args } if args.is_empty() => path.join("::"),
            RnxTy::Named { path, args } => format!("{}<{}>", path.join("::"), args.iter().map(RnxTy::ty_text).collect::<Vec<_>>().join(", ")),
            RnxTy::Slice(t) => format!("[{}]", t.ty_text()),
            RnxTy::Array(t, n) => format!("[{}; {n}]", t.ty_text()),
            RnxTy::Vec(t) => format!("Vec<{}>", t.ty_text()),
            RnxTy::Option(t) => format!("Option<{}>", t.ty_text()),
            RnxTy::Result(a, b) => format!("Result<{}, {}>", a.ty_text(), b.ty_text()),
            RnxTy::Tuple(items) => format!("({})", items.iter().map(RnxTy::ty_text).collect::<Vec<_>>().join(", ")),
            RnxTy::Ref { inner, .. } => format!("&{}", inner.ty_text()),
            RnxTy::Ptr { inner, .. } => format!("*{}", inner.ty_text()),
            RnxTy::Future(t) => format!("Future<{}>", t.ty_text()),
            RnxTy::Iterator(t) => format!("Iterator<Item = {}>", t.ty_text()),
            RnxTy::Callback { inputs, output, .. } => {
                let args = inputs.iter().map(RnxTy::ty_text).collect::<Vec<_>>().join(", ");
                match output {
                    Some(ty) => format!("fn({args}) -> {}", ty.ty_text()),
                    None => format!("fn({args})"),
                }
            }
            RnxTy::Assoc { self_ty, trait_path, trait_args, name, args } => {
                let trait_text = if trait_path.is_empty() {
                    String::new()
                } else if trait_args.is_empty() {
                    format!(" as {}", trait_path.join("::"))
                } else {
                    format!(" as {}<{}>", trait_path.join("::"), trait_args.iter().map(RnxTy::ty_text).collect::<Vec<_>>().join(", "))
                };
                let args_text = if args.is_empty() {
                    String::new()
                } else {
                    format!("<{}>", args.iter().map(RnxTy::ty_text).collect::<Vec<_>>().join(", "))
                };
                format!("<{}{}>::{}{}", self_ty.ty_text(), trait_text, name, args_text)
            }
            RnxTy::ImplTrait { traits, trait_name, target, .. } => {
                let names = if traits.is_empty() {
                    trait_name.clone()
                } else {
                    traits.iter().map(|bound| bound.short_name()).collect::<Vec<_>>().join(" + ")
                };
                format!("impl {names} -> {}", target.ty_text())
            }
            RnxTy::Unsupported(reason) => format!("unsupported({reason})"),
            other => format!("{other:?}"),
        }
    }
}

impl FnSig {
    pub fn ty_text(&self) -> String {
        let params = self.params.iter().map(|(n, t)| format!("{}: {}", n, t.ty_text())).collect::<Vec<_>>().join(", ");
        match &self.result {
            Some(t) => format!("fn({params}) -> {}", t.ty_text()),
            None => format!("fn({params})"),
        }
    }
}

impl RustItem {
    pub fn is_async(&self) -> bool {
        self.is_async
    }
}

fn enum_value_item(name: &str, variants: Vec<(String, Vec<RnxTy>)>) -> RustItem {
    RustItem {
        name: name.to_string(),
        shape: Some(TypeShape::Enum { type_params: Vec::new(), variants, field_names: BTreeMap::new() }),
        path: vec!["style".to_string()],
        kind: RustItemKind::Enum,
        ..Default::default()
    }
}

fn named(name: &str) -> RnxTy {
    RnxTy::Named { path: vec![name.to_string()], args: Vec::new() }
}

pub fn style_value_items() -> Vec<RustItem> {
    let generic_family = enum_value_item("GenericFamily", vec![
        ("Serif".to_string(), Vec::new()),
        ("SansSerif".to_string(), Vec::new()),
        ("Monospace".to_string(), Vec::new()),
        ("Cursive".to_string(), Vec::new()),
        ("Fantasy".to_string(), Vec::new()),
        ("SystemUi".to_string(), Vec::new()),
        ("UiSerif".to_string(), Vec::new()),
        ("UiSansSerif".to_string(), Vec::new()),
        ("UiMonospace".to_string(), Vec::new()),
        ("UiRounded".to_string(), Vec::new()),
        ("Emoji".to_string(), Vec::new()),
        ("Math".to_string(), Vec::new()),
        ("FangSong".to_string(), Vec::new()),
    ]);
    let family_name = enum_value_item("FontFamilyName", vec![
        ("Named".to_string(), vec![RnxTy::Str]),
        ("Generic".to_string(), vec![named("GenericFamily")]),
    ]);
    let font_family = enum_value_item("FontFamily", vec![
        ("Source".to_string(), vec![RnxTy::Str]),
        ("Single".to_string(), vec![named("FontFamilyName")]),
    ]);
    let font_style = enum_value_item("FontStyle", vec![
        ("Normal".to_string(), Vec::new()),
        ("Italic".to_string(), Vec::new()),
    ]);
    let style_property = enum_value_item("StyleProperty", vec![
        ("FontSize".to_string(), vec![RnxTy::F32]),
        ("FontStyle".to_string(), vec![named("FontStyle")]),
        ("LineHeight".to_string(), vec![named("LineHeight")]),
        ("WordSpacing".to_string(), vec![RnxTy::F32]),
        ("LetterSpacing".to_string(), vec![RnxTy::F32]),
        ("FontWeight".to_string(), vec![RnxTy::I64]),
        ("FontFamily".to_string(), vec![RnxTy::Str]),
        ("Underline".to_string(), vec![RnxTy::I64]),
        ("Strikethrough".to_string(), vec![RnxTy::I64]),
    ]);
    vec![generic_family, family_name, font_family, font_style, style_property]
}

pub fn grapheme_value_items() -> Vec<RustItem> {
    let signature = FnSig {
        params: vec![("text".to_string(), RnxTy::Str), ("at".to_string(), RnxTy::Usize)],
        result: Some(RnxTy::Usize),
    };
    ["grapheme_next", "grapheme_prev"].into_iter().map(|name| RustItem {
        name: name.to_string(),
        typed_signature: Some(signature.clone()),
        path: vec!["parley".to_string()],
        kind: RustItemKind::Function,
        ..Default::default()
    }).collect()
}

pub fn range_value_item() -> RustItem {
    let idx = RnxTy::Named { path: vec!["Idx".to_string()], args: Vec::new() };
    RustItem {
        name: "Range".to_string(),
        shape: Some(TypeShape::Struct {
            type_params: vec!["Idx".to_string()],
            fields: vec![("start".to_string(), idx.clone()), ("end".to_string(), idx)],
            all_public: true,
        }),
        path: vec!["std".to_string(), "ops".to_string()],
        kind: RustItemKind::Struct,
        is_generic: true,
        type_params: vec!["Idx".to_string()],
        rust_def_path: vec!["std".to_string(), "ops".to_string(), "Range".to_string()],
        ..Default::default()
    }
}

pub fn style_value_exclusions() -> Vec<(String, String)> {
    vec![
        ("parley::style::FontFamily::List".to_string(), "Cow<'a, [FontFamilyName]> has no rnx value shape".to_string()),
        ("parley::font::FontStyle::Oblique".to_string(), "Option<f32> payload does not lower".to_string()),
        ("parley::style::StyleProperty::FontWidth".to_string(), "parlance::font::FontWidth has a private tuple field".to_string()),
        ("parley::style::StyleProperty::FontVariations".to_string(), "parley::style::FontVariations variants use unlowerable payloads".to_string()),
        ("parley::style::StyleProperty::FontFeatures".to_string(), "parley::style::FontFeatures variants use unlowerable payloads".to_string()),
        ("parley::style::StyleProperty::Locale".to_string(), "parlance::language::Language has no rnx value shape".to_string()),
        ("parley::style::StyleProperty::Brush".to_string(), "generic brush type has no concrete value shape".to_string()),
        ("parley::style::StyleProperty::UnderlineBrush".to_string(), "generic brush type has no concrete value shape".to_string()),
        ("parley::style::StyleProperty::StrikethroughBrush".to_string(), "generic brush type has no concrete value shape".to_string()),
        ("parley::style::StyleProperty::UnderlineOffset".to_string(), "Option<f32> payload does not lower".to_string()),
        ("parley::style::StyleProperty::UnderlineSize".to_string(), "Option<f32> payload does not lower".to_string()),
        ("parley::style::StyleProperty::StrikethroughOffset".to_string(), "Option<f32> payload does not lower".to_string()),
        ("parley::style::StyleProperty::StrikethroughSize".to_string(), "Option<f32> payload does not lower".to_string()),
        ("parley::style::StyleProperty::VerticalAlign".to_string(), "variant payload does not lower".to_string()),
        ("parley::style::StyleProperty::WordBreak".to_string(), "variant payload does not lower".to_string()),
        ("parley::style::StyleProperty::LineBreak".to_string(), "variant payload does not lower".to_string()),
        ("parley::style::StyleProperty::OverflowWrap".to_string(), "variant payload does not lower".to_string()),
        ("parley::style::StyleProperty::TextWrapMode".to_string(), "variant payload does not lower".to_string()),
        ("parley::style::StyleProperty::WhiteSpaceCollapse".to_string(), "variant payload does not lower".to_string()),
    ]
}

fn id_of(value: &Value) -> Option<String> {
    value.as_str().map(str::to_string).or_else(|| value.as_u64().map(|n| n.to_string()))
}

fn push_path(path: &[String], name: &str) -> Vec<String> {
    let mut out = path.to_vec();
    if out.last().is_some_and(|last| last == name) {
        return out;
    }
    out.push(name.to_string());
    out
}

fn collect_canonical_paths(
    index: &serde_json::Map<String, Value>,
    root: &Value,
    definition_paths: Option<&serde_json::Map<String, Value>>,
) -> BTreeMap<String, Vec<String>> {
    let local_crate = id_of(root)
        .and_then(|id| index.get(&id))
        .and_then(|item| item.get("crate_id"))
        .and_then(Value::as_u64);
    let is_local = |id: &str| -> bool {
        let Some(entries) = definition_paths else { return true; };
        let Some(entry) = entries.get(id) else { return true; };
        match (entry.get("crate_id").and_then(Value::as_u64), local_crate) {
            (Some(item_crate), Some(root_crate)) => item_crate == root_crate,
            _ => true,
        }
    };
    let mut paths: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut queue = std::collections::VecDeque::new();
    if let Some(id) = id_of(root) {
        queue.push_back((id, Vec::new(), false, false));
    }
    let mut seen = BTreeSet::new();
    while let Some((id, path, via_glob, via_use)) = queue.pop_front() {
        if path.len() > 24 || !seen.insert((id.clone(), path.clone(), via_glob, via_use)) {
            continue;
        }
        if !is_local(&id) {
            continue;
        }
        let Some(item) = index.get(&id) else { continue };
        let visible = is_visible(item);
        if !visible && !via_use {
            continue;
        }
        let inner = item.get("inner").and_then(Value::as_object);
        let is_module = inner.is_some_and(|i| i.get("module").is_some());
        if visible {
            if let Some(name) = item.get("name").and_then(Value::as_str) {
                let candidate = if via_use && (via_glob && is_module || !via_glob) {
                    path.clone()
                } else {
                    push_path(&path, name)
                };
                let entry = paths.entry(id.clone()).or_default();
                if entry.is_empty() || candidate.len() < entry.len() {
                    *entry = candidate;
                }
            }
        }
        let Some(module) = inner.and_then(|i| i.get("module")).and_then(Value::as_object) else {
            continue;
        };
        let Some(children) = module.get("items").and_then(Value::as_array) else { continue };
        for child in children {
            let Some(cid) = id_of(child) else { continue };
            if !is_local(&cid) {
                continue;
            }
            let Some(citem) = index.get(&cid) else { continue };
            if !is_visible(citem) {
                continue;
            }
            let cinner = citem.get("inner").and_then(Value::as_object);
            if cinner.and_then(|i| i.get("module")).is_some() {
                if let Some(name) = citem.get("name").and_then(Value::as_str) {
                    let mut next = path.clone();
                    next.push(name.to_string());
                    queue.push_back((cid, next, false, false));
                }
            } else if let Some(use_item) = cinner.and_then(|i| i.get("use")).and_then(Value::as_object) {
                let Some(target) = use_item.get("id").and_then(id_of) else { continue };
                if !is_local(&target) {
                    continue;
                }
                if use_item.get("is_glob").and_then(Value::as_bool).unwrap_or(false) {
                    queue.push_back((target, path.clone(), true, true));
                    continue;
                }
                let mut next = path.clone();
                if let Some(alias) = use_item.get("name").and_then(Value::as_str) {
                    next.push(alias.to_string());
                }
                queue.push_back((target, next, false, true));
            } else if let Some(name) = citem.get("name").and_then(Value::as_str) {
                let mut candidate = path.clone();
                candidate.push(name.to_string());
                let entry = paths.entry(cid).or_default();
                if entry.is_empty() || candidate.len() < entry.len() {
                    *entry = candidate;
                }
            }
        }
    }
    paths
}

fn collect_public_paths(index: &serde_json::Map<String, Value>, root: &Value) -> BTreeMap<String, Vec<String>> {
    let mut paths = BTreeMap::new();
    let mut queue = std::collections::VecDeque::new();
    if let Some(id) = id_of(root) {
        queue.push_back((id, Vec::new(), false, false));
    }
    let mut seen = BTreeSet::new();
    while let Some((id, path, via_glob, via_use)) = queue.pop_front() {
        if path.len() > 24 || !seen.insert((id.clone(), path.clone(), via_glob, via_use)) {
            continue;
        }
        let Some(item) = index.get(&id) else { continue };
        if !is_visible(item) {
            continue;
        }
        let inner = item.get("inner").and_then(Value::as_object);
        let is_module = inner.is_some_and(|i| i.get("module").is_some());
        if let Some(name) = item.get("name").and_then(Value::as_str) {
            let candidate = if via_use && (via_glob && is_module || !via_glob) {
                path.clone()
            } else {
                push_path(&path, name)
            };
            let entry: &mut Vec<String> = paths.entry(id.clone()).or_default();
            if entry.len() < candidate.len() { *entry = candidate; }
        }
        let Some(module) = inner.and_then(|i| i.get("module")).and_then(Value::as_object) else {
            continue;
        };
        let Some(children) = module.get("items").and_then(Value::as_array) else { continue };
        for child in children {
            let Some(cid) = id_of(child) else { continue };
            let Some(citem) = index.get(&cid) else { continue };
            if !is_visible(citem) {
                continue;
            }
            let cinner = citem.get("inner").and_then(Value::as_object);
            if cinner.and_then(|i| i.get("module")).is_some() {
                if let Some(name) = citem.get("name").and_then(Value::as_str) {
                    let mut next = path.clone();
                    next.push(name.to_string());
                    queue.push_back((cid, next, false, false));
                }
            } else if let Some(use_item) = cinner.and_then(|i| i.get("use")).and_then(Value::as_object) {
                let Some(target) = use_item.get("id").and_then(id_of) else { continue };
                if use_item.get("is_glob").and_then(Value::as_bool).unwrap_or(false) {
                    queue.push_back((target, path.clone(), true, true));
                    continue;
                }
                let mut next = path.clone();
                if let Some(alias) = use_item.get("name").and_then(Value::as_str) {
                    next.push(alias.to_string());
                }
                queue.push_back((target, next, false, true));
            } else if let Some(name) = citem.get("name").and_then(Value::as_str) {
                let mut candidate = path.clone();
                candidate.push(name.to_string());
                let entry: &mut Vec<String> = paths.entry(cid).or_default();
                if entry.len() < candidate.len() { *entry = candidate; }
            }
        }
    }
    paths
}

pub fn referenced_external_crates(text: &str) -> BTreeSet<String> {
    let Ok(root) = cached_rustdoc_value(text) else { return BTreeSet::new() };
    referenced_external_crates_value(&root)
}

pub fn referenced_external_crates_value(root: &Value) -> BTreeSet<String> {
    let Some(paths) = root.get("paths").and_then(Value::as_object) else { return BTreeSet::new() };
    let Some(external) = root.get("external_crates").and_then(Value::as_object) else { return BTreeSet::new() };
    let Some(index) = root.get("index").and_then(Value::as_object) else { return BTreeSet::new() };
    fn collect(value: &Value, ids: &mut BTreeSet<String>) {
        match value {
            Value::Object(map) => {
                if let Some(id) = map
                    .get("resolved_path")
                    .and_then(|path| path.get("id"))
                    .and_then(id_of)
                {
                    ids.insert(id);
                }
                for child in map.values() {
                    collect(child, ids);
                }
            }
            Value::Array(items) => {
                for item in items {
                    collect(item, ids);
                }
            }
            _ => {}
        }
    }
    let mut referenced = BTreeSet::new();
    for item in index.values() {
        if item.get("visibility").and_then(Value::as_str) != Some("public") {
            continue;
        }
        collect(item, &mut referenced);
    }
    let mut out = BTreeSet::new();
    for id in referenced {
        let Some(entry) = paths.get(&id) else { continue };
        let Some(crate_id) = entry.get("crate_id").and_then(Value::as_u64) else { continue };
        if crate_id == 0 {
            continue;
        }
        let Some(name) = external
            .get(&crate_id.to_string())
            .and_then(|info| info.get("name"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        if !matches!(name, "std" | "core" | "alloc") {
            out.insert(name.to_string());
        }
    }
    out
}

pub fn referenced_external_kinds_value(root: &Value) -> BTreeMap<String, BTreeMap<String, String>> {
    let Some(paths) = root.get("paths").and_then(Value::as_object) else { return BTreeMap::new() };
    let Some(external) = root.get("external_crates").and_then(Value::as_object) else { return BTreeMap::new() };
    let Some(index) = root.get("index").and_then(Value::as_object) else { return BTreeMap::new() };
    let mut info_by_id: BTreeMap<String, (String, String, String)> = BTreeMap::new();
    for (id, entry) in paths {
        let Some(crate_id) = entry.get("crate_id").and_then(Value::as_u64) else { continue };
        if crate_id == 0 {
            continue;
        }
        let Some(kind) = entry.get("kind").and_then(Value::as_str) else { continue };
        let Some(name) = external
            .get(&crate_id.to_string())
            .and_then(|info| info.get("name"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        let Some(short) = entry
            .get("path")
            .and_then(Value::as_array)
            .and_then(|path| path.last())
            .and_then(Value::as_str)
        else {
            continue;
        };
        info_by_id.insert(id.clone(), (kind.to_string(), name.to_string(), short.to_string()));
    }
    fn collect(value: &Value, ids: &mut BTreeSet<String>) {
        match value {
            Value::Object(map) => {
                if let Some(id) = map
                    .get("resolved_path")
                    .and_then(|path| path.get("id"))
                    .and_then(id_of)
                {
                    ids.insert(id);
                }
                for child in map.values() {
                    collect(child, ids);
                }
            }
            Value::Array(items) => {
                for item in items {
                    collect(item, ids);
                }
            }
            _ => {}
        }
    }
    let mut referenced = BTreeSet::new();
    for item in index.values() {
        let visibility = item.get("visibility").and_then(Value::as_str);
        let handle_method = visibility == Some("default")
            && item.get("inner").and_then(|inner| inner.get("function")).is_some()
            && item.get("inner")
                .and_then(|inner| inner.get("function"))
                .and_then(|function| function.get("sig"))
                .and_then(|sig| sig.get("output"))
                .is_some_and(|output| {
                    let mut ids = BTreeSet::new();
                    collect(output, &mut ids);
                    ids.iter().any(|id| info_by_id.get(id).is_some_and(|(kind, _, _)| kind == "struct"))
                });
        if visibility != Some("public") && !handle_method {
            continue;
        }
        collect(item, &mut referenced);
    }
    let mut out: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for id in referenced {
        let Some((kind, crate_name, short)) = info_by_id.get(&id) else { continue };
        if kind != "enum" && kind != "struct" && kind != "type_alias" {
            continue;
        }
        out.entry(crate_name.clone()).or_default().entry(short.clone()).or_insert_with(|| kind.clone());
    }
    out
}

pub fn pub_use_routes(
    entry_crate: &str,
    docs: &[(&str, &Value)],
) -> BTreeMap<Vec<String>, Vec<String>> {
    pub_use_routes_with_evidence(entry_crate, docs).0
}

fn structural_def_paths(
    crate_name: &str,
    index: &serde_json::Map<String, Value>,
    root: &Value,
) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let Some(root_id) = id_of(root) else { return out };
    let root_path = vec![crate_name.to_string()];
    out.insert(root_id.clone(), root_path.clone());
    let mut queue: std::collections::VecDeque<(String, Vec<String>)> = std::collections::VecDeque::new();
    queue.push_back((root_id, root_path));
    let mut queued: BTreeSet<String> = BTreeSet::new();
    loop {
        while let Some((module_id, module_path)) = queue.pop_front() {
            if !queued.insert(module_id.clone()) {
                continue;
            }
            let Some(item) = index.get(&module_id) else { continue };
            let Some(children) = item
                .get("inner")
                .and_then(|inner| inner.get("module"))
                .and_then(|module| module.get("items"))
                .and_then(Value::as_array)
            else {
                continue;
            };
            for child in children {
                let Some(cid) = id_of(child) else { continue };
                let Some(citem) = index.get(&cid) else { continue };
                let cinner = citem.get("inner").and_then(Value::as_object);
                if cinner.is_some_and(|inner| inner.contains_key("use")) {
                    continue;
                }
                let Some(name) = citem.get("name").and_then(Value::as_str) else { continue };
                let mut child_path = module_path.clone();
                child_path.push(name.to_string());
                out.entry(cid.clone()).or_insert_with(|| child_path.clone());
                if cinner.is_some_and(|inner| inner.contains_key("module")) {
                    queue.push_back((cid, child_path));
                }
            }
        }
        let mut seeded = false;
        for (id, item) in index {
            if out.contains_key(id) || queued.contains(id) {
                continue;
            }
            let is_module = item
                .get("inner")
                .and_then(|inner| inner.get("module"))
                .is_some();
            if !is_module {
                continue;
            }
            let Some(name) = item.get("name").and_then(Value::as_str) else { continue };
            let Some(parent_id) = item
                .get("visibility")
                .and_then(|visibility| visibility.get("restricted"))
                .and_then(|restricted| restricted.get("parent"))
                .and_then(id_of)
            else {
                continue;
            };
            let Some(parent_path) = out.get(&parent_id).cloned() else { continue };
            let mut child_path = parent_path;
            child_path.push(name.to_string());
            out.insert(id.clone(), child_path.clone());
            queue.push_back((id.clone(), child_path));
            seeded = true;
        }
        if !seeded {
            break;
        }
    }
    out
}

type RouteContainment = BTreeMap<Vec<String>, BTreeSet<Vec<String>>>;
type RouteUseEdges = BTreeMap<Vec<String>, BTreeSet<(Vec<String>, Option<String>)>>;

fn route_graph(docs: &[(&str, &Value)], include_hidden: bool) -> (RouteContainment, RouteUseEdges) {
    let mut containment: RouteContainment = BTreeMap::new();
    let mut use_edges: RouteUseEdges = BTreeMap::new();
    for (crate_name, root) in docs {
        let Some(index) = root.get("index").and_then(Value::as_object) else { continue };
        let mut def: BTreeMap<String, Vec<String>> = BTreeMap::new();
        if let Some(paths) = root.get("paths").and_then(Value::as_object) {
            for (id, entry) in paths {
                if let Some(path) = entry.get("path").and_then(Value::as_array) {
                    let segments: Vec<String> = path.iter().filter_map(Value::as_str).map(str::to_string).collect();
                    if !segments.is_empty() {
                        def.insert(id.clone(), segments);
                    }
                }
            }
        }
        if let Some(root_id) = root.get("root").and_then(id_of) {
            def.entry(root_id).or_insert_with(|| vec![crate_name.to_string()]);
        }
        let structural = if include_hidden {
            structural_def_paths(crate_name, index, root.get("root").unwrap_or(&Value::Null))
        } else {
            BTreeMap::new()
        };
        let effective = |id: &str| def.get(id).or_else(|| structural.get(id)).cloned();
        for (id, item) in index {
            let Some(module) = item.get("inner").and_then(|inner| inner.get("module")).and_then(Value::as_object) else {
                continue;
            };
            let Some(module_def) = effective(id) else { continue };
            let Some(children) = module.get("items").and_then(Value::as_array) else { continue };
            for child in children {
                let Some(cid) = id_of(child) else { continue };
                let Some(citem) = index.get(&cid) else { continue };
                let visible = citem.get("visibility").and_then(Value::as_str) == Some("public")
                    && (include_hidden || !is_hidden(citem));
                if !visible {
                    continue;
                }
                let cinner = citem.get("inner").and_then(Value::as_object);
                if let Some(use_item) = cinner.and_then(|i| i.get("use")).and_then(Value::as_object) {
                    let Some(target_id) = use_item.get("id").and_then(id_of) else { continue };
                    let Some(target) = effective(&target_id) else { continue };
                    let label = if use_item.get("is_glob").and_then(Value::as_bool).unwrap_or(false) {
                        None
                    } else {
                        use_item.get("name").and_then(Value::as_str).map(str::to_string)
                    };
                    if label.as_deref() == Some("_") {
                        continue;
                    }
                    use_edges.entry(module_def.clone()).or_default().insert((target, label));
                } else {
                    let Some(child_def) = effective(&cid) else { continue };
                    if child_def.len() == module_def.len() + 1
                        && child_def[..module_def.len()] == module_def[..]
                    {
                        containment.entry(module_def.clone()).or_default().insert(child_def.clone());
                    }
                }
            }
        }
    }
    (containment, use_edges)
}

fn pruned_glob_targets(containment: &RouteContainment, use_edges: &RouteUseEdges) -> Vec<Vec<String>> {
    use_edges.values()
        .flat_map(|edges| edges.iter())
        .filter(|(_, label)| label.is_none())
        .map(|(target, _)| target.clone())
        .filter(|target| target.len() > 1
            && !use_edges.contains_key(target)
            && !containment.contains_key(target))
        .collect()
}

pub fn pruned_glob_target_crates(docs: &[(&str, &Value)], include_hidden: bool) -> BTreeSet<String> {
    let (containment, use_edges) = route_graph(docs, include_hidden);
    pruned_glob_targets(&containment, &use_edges)
        .into_iter()
        .map(|target| target.into_iter().next().unwrap_or_default())
        .filter(|name| !name.is_empty())
        .collect()
}

fn evidence_shortest_routes(
    entry_crate: &str,
    containment: &RouteContainment,
    use_edges: &RouteUseEdges,
) -> BTreeMap<Vec<String>, Vec<String>> {
    let start = vec![entry_crate.to_string()];
    let mut best: BTreeMap<Vec<String>, Vec<String>> = BTreeMap::new();
    let mut frontier: BTreeSet<(usize, Vec<String>, Vec<String>)> = BTreeSet::new();
    frontier.insert((0, Vec::new(), start.clone()));
    while let Some((_, route, node)) = frontier.pop_first() {
        if let Some(known) = best.get(&node) {
            if known.len() < route.len() || (known.len() == route.len() && known.as_slice() < route.as_slice()) {
                continue;
            }
        }
        best.insert(node.clone(), route.clone());
        if let Some(children) = containment.get(&node) {
            for child in children {
                let Some(last) = child.last() else { continue };
                let mut next_route = route.clone();
                next_route.push(last.clone());
                let known = best.get(child);
                if known.is_none_or(|known| next_route.len() < known.len() || (next_route.len() == known.len() && next_route.as_slice() < known.as_slice())) {
                    frontier.insert((next_route.len(), next_route, child.clone()));
                }
            }
        }
        if let Some(edges) = use_edges.get(&node) {
            for (target, label) in edges {
                let mut next_route = route.clone();
                if let Some(label) = label {
                    next_route.push(label.clone());
                }
                let known = best.get(target);
                if known.is_none_or(|known| next_route.len() < known.len() || (next_route.len() == known.len() && next_route.as_slice() < known.as_slice())) {
                    frontier.insert((next_route.len(), next_route, target.clone()));
                }
            }
        }
    }
    best
}

pub fn pub_use_routes_with_evidence(
    entry_crate: &str,
    docs: &[(&str, &Value)],
) -> (BTreeMap<Vec<String>, Vec<String>>, BTreeMap<Vec<String>, Vec<String>>) {
    let (best, _tainted) = pub_use_routes_normal(entry_crate, docs);
    (best.clone(), best)
}

fn pub_use_routes_normal(
    entry_crate: &str,
    docs: &[(&str, &Value)],
) -> (BTreeMap<Vec<String>, Vec<String>>, BTreeSet<Vec<String>>) {
    let (containment, mut use_edges) = route_graph(docs, false);
    // A glob target submodule can be absent from every doc when rustdoc prunes
    // a doc(hidden) reexport subtree; its contents are then only reachable
    // through that crate's root reexports, so route glob targets to the root.
    let glob_targets: Vec<Vec<String>> = use_edges.values()
        .flat_map(|edges| edges.iter())
        .filter(|(_, label)| label.is_none())
        .map(|(target, _)| target.clone())
        .filter(|target| target.len() > 1
            && !use_edges.contains_key(target)
            && !containment.contains_key(target))
        .collect();
    let mut flattened_edges: BTreeSet<(Vec<String>, Vec<String>)> = BTreeSet::new();
    for target in glob_targets {
        let root = vec![target[0].clone()];
        flattened_edges.insert((target.clone(), root.clone()));
        use_edges.entry(target).or_default().insert((root, None));
    }
    let start = vec![entry_crate.to_string()];
    let mut best_by_state: BTreeMap<(Vec<String>, bool, bool), Vec<String>> = BTreeMap::new();
    let mut frontier: BTreeSet<(usize, Vec<String>, Vec<String>, bool, bool)> = BTreeSet::new();
    frontier.insert((0, Vec::new(), start.clone(), false, false));
    best_by_state.insert((start, false, false), Vec::new());
    let mut consider = |best_by_state: &mut BTreeMap<(Vec<String>, bool, bool), Vec<String>>, frontier: &mut BTreeSet<(usize, Vec<String>, Vec<String>, bool, bool)>, node: Vec<String>, route: Vec<String>, flattened: bool, tainted: bool| {
        let key = (node.clone(), flattened, tainted);
        let known = best_by_state.get(&key);
        if known.is_none_or(|known| route.len() < known.len() || (route.len() == known.len() && route.as_slice() < known.as_slice())) {
            best_by_state.insert(key, route.clone());
            frontier.insert((route.len(), route, node, flattened, tainted));
        }
    };
    while let Some((_, route, node, flattened, tainted)) = frontier.pop_first() {
        if best_by_state.get(&(node.clone(), flattened, tainted)).is_some_and(|known| known.len() < route.len() || (known.len() == route.len() && known.as_slice() < route.as_slice())) {
            continue;
        }
        if let Some(children) = containment.get(&node) {
            for child in children {
                let child_is_module = containment.contains_key(child) || use_edges.contains_key(child);
                let mut next_route = route.clone();
                if !(flattened && child_is_module) {
                    let Some(last) = child.last() else { continue };
                    next_route.push(last.clone());
                }
                consider(&mut best_by_state, &mut frontier, child.clone(), next_route, flattened, tainted);
            }
        }
        if let Some(edges) = use_edges.get(&node) {
            for (target, label) in edges {
                let mut next_route = route.clone();
                let (next_flattened, next_tainted) = match label {
                    Some(label) => {
                        next_route.push(label.clone());
                        (false, tainted)
                    }
                    None if flattened_edges.contains(&(node.clone(), target.clone())) => (true, true),
                    None => (flattened, tainted),
                };
                consider(&mut best_by_state, &mut frontier, target.clone(), next_route, next_flattened, next_tainted);
            }
        }
    }
    let mut best: BTreeMap<Vec<String>, Vec<String>> = BTreeMap::new();
    let mut tainted: BTreeSet<Vec<String>> = BTreeSet::new();
    for ((node, _flattened, node_tainted), route) in best_by_state {
        let known = best.get(&node);
        if known.is_none_or(|known| route.len() < known.len() || (route.len() == known.len() && route.as_slice() < known.as_slice())) {
            best.insert(node.clone(), route);
            if node_tainted {
                tainted.insert(node.clone());
            } else {
                tainted.remove(&node);
            }
        }
    }
    (best, tainted)
}

pub fn pub_use_routes_resolved(
    entry_crate: &str,
    normal_docs: &[(&str, &Value)],
    evidence_docs: &[(&str, &Value)],
) -> (BTreeMap<Vec<String>, Vec<String>>, BTreeMap<Vec<String>, Vec<String>>) {
    let (normal, tainted) = pub_use_routes_normal(entry_crate, normal_docs);
    let (containment, use_edges) = route_graph(evidence_docs, true);
    let evidence = evidence_shortest_routes(entry_crate, &containment, &use_edges);
    let mut resolved: BTreeMap<Vec<String>, Vec<String>> = BTreeMap::new();
    for (node, route) in &normal {
        if tainted.contains(node) {
            if let Some(evidence_route) = evidence.get(node) {
                resolved.insert(node.clone(), evidence_route.clone());
            }
        } else {
            resolved.insert(node.clone(), route.clone());
        }
    }
    for (node, route) in &evidence {
        resolved.entry(node.clone()).or_insert_with(|| route.clone());
    }
    (resolved.clone(), resolved)
}

struct ImplInfo {
    owner_id: String,
    owner: String,
    path: Vec<String>,
    canonical_path: Vec<String>,
    type_params: Vec<String>,
    lifetimes: usize,
    owner_args: Vec<String>,
    bounds: Vec<(String, Vec<String>)>,
}

fn generic_bounds(generics: Option<&Value>) -> Vec<(String, Vec<String>)> {
    let mut out = Vec::new();
    for param in generics.and_then(|g| g.get("params")).and_then(Value::as_array).into_iter().flatten() {
        let name = param.get("name").and_then(Value::as_str).unwrap_or("");
        let traits: Vec<String> = param.get("kind").and_then(|k| k.get("type")).and_then(|t| t.get("bounds")).and_then(Value::as_array).into_iter().flatten()
            .filter_map(|bound| bound.get("trait_bound").and_then(|b| b.get("trait")).and_then(|t| t.get("path")).and_then(Value::as_str))
            .map(|path| path.rsplit("::").next().unwrap_or(path).to_string())
            .filter(|name| !matches!(name.as_str(), "Send" | "Sync"))
            .collect();
        if !traits.is_empty() {
            out.push((name.to_string(), traits));
        }
    }
    for predicate in generics.and_then(|g| g.get("where_predicates")).and_then(Value::as_array).into_iter().flatten() {
        let bounds = predicate.get("bound_predicate").and_then(|b| b.get("bounds")).and_then(Value::as_array).cloned().unwrap_or_default();
        let named_bounds: Vec<(String, Vec<String>)> = bounds.iter()
            .filter_map(|bound| {
                let trait_name = bound.get("trait_bound").and_then(|tb| tb.get("trait")).and_then(|t| t.get("path")).and_then(Value::as_str)?;
                let short = trait_name.rsplit("::").next().unwrap_or(trait_name).to_string();
                if matches!(short.as_str(), "Send" | "Sync") {
                    return None;
                }
                let mut params = Vec::new();
                collect_generic_param_names(bound.get("trait_bound").and_then(|tb| tb.get("trait")), &mut params);
                if params.is_empty() {
                    if let Some(name) = predicate.get("bound_predicate").and_then(|b| b.get("type")).and_then(|t| t.get("generic")).and_then(Value::as_str) {
                        params.push(name.to_string());
                    }
                }
                Some((short, params))
            })
            .collect();
        for (trait_name, params) in named_bounds {
            for name in params {
                if let Some(existing) = out.iter_mut().find(|(param, _)| param == &name) {
                    if !existing.1.contains(&trait_name) {
                        existing.1.push(trait_name.clone());
                    }
                } else {
                    out.push((name, vec![trait_name.clone()]));
                }
            }
        }
    }
    out
}

fn collect_generic_param_names(value: Option<&Value>, out: &mut Vec<String>) {
    match value {
        Some(Value::Object(map)) => {
            if let Some(Value::String(name)) = map.get("generic") {
                if !out.contains(name) {
                    out.push(name.clone());
                }
                return;
            }
            for child in map.values() {
                collect_generic_param_names(Some(child), out);
            }
        }
        Some(Value::Array(items)) => {
            for child in items {
                collect_generic_param_names(Some(child), out);
            }
        }
        _ => {}
    }
}

fn callback_bounds(generics: Option<&Value>) -> BTreeMap<String, RnxTy> {
    let mut out = BTreeMap::new();
    let collect = |params: Option<&Vec<Value>>, out: &mut BTreeMap<String, RnxTy>| {
        for param in params.into_iter().flatten() {
            let Some(name) = param.get("name").and_then(Value::as_str) else { continue };
            let bounds = param
                .get("kind")
                .and_then(|kind| kind.get("type"))
                .and_then(|ty| ty.get("bounds"))
                .and_then(Value::as_array);
            for bound in bounds.into_iter().flatten() {
                if let Some(ty) = parse_callable_bound(bound) {
                    out.insert(name.to_string(), ty);
                }
            }
        }
    };
    collect(generics.and_then(|g| g.get("params")).and_then(Value::as_array), &mut out);
    for predicate in generics.and_then(|g| g.get("where_predicates")).and_then(Value::as_array).into_iter().flatten() {
        let Some(name) = predicate.get("bound_predicate").and_then(|b| b.get("type")).and_then(|t| t.get("generic")).and_then(Value::as_str) else { continue };
        for bound in predicate.get("bound_predicate").and_then(|b| b.get("bounds")).and_then(Value::as_array).into_iter().flatten() {
            if let Some(ty) = parse_callable_bound(bound) {
                out.insert(name.to_string(), ty);
            }
        }
    }
    out
}

fn foreign_trait_bounds(generics: Option<&Value>) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    for (param, traits) in generic_bounds(generics) {
        let names: Vec<String> = traits.iter()
            .filter(|trait_name| !matches!(trait_name.as_str(), "Fn" | "FnMut" | "FnOnce"))
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if !names.is_empty() {
            out.insert(param, names);
        }
    }
    out
}

fn foreign_trait_bound_args(generics: Option<&Value>) -> BTreeMap<(String, String), Vec<RnxTy>> {
    let mut out = BTreeMap::new();
    let collect = |params: Option<&Vec<Value>>, out: &mut BTreeMap<(String, String), Vec<RnxTy>>| {
        for param in params.into_iter().flatten() {
            let Some(name) = param.get("name").and_then(Value::as_str) else { continue };
            let bounds = param
                .get("kind")
                .and_then(|kind| kind.get("type"))
                .and_then(|ty| ty.get("bounds"))
                .and_then(Value::as_array);
            for bound in bounds.into_iter().flatten() {
                if is_auto_trait_bound(bound) {
                    continue;
                }
                let Some(trait_value) = bound.get("trait_bound").and_then(|b| b.get("trait")) else { continue };
                let path = trait_value.get("path").and_then(Value::as_str).unwrap_or("");
                let short = path.rsplit("::").next().unwrap_or(path);
                if matches!(short, "Fn" | "FnMut" | "FnOnce") {
                    continue;
                }
                let args = bound_args(trait_value, short);
                if !args.is_empty() && !args.iter().any(|ty| matches!(ty, RnxTy::Unsupported(_))) {
                    out.entry((name.to_string(), short.to_string())).or_insert_with(|| args.clone());
                }
            }
        }
    };
    collect(generics.and_then(|g| g.get("params")).and_then(Value::as_array), &mut out);
    for predicate in generics.and_then(|g| g.get("where_predicates")).and_then(Value::as_array).into_iter().flatten() {
        let Some(name) = predicate.get("bound_predicate").and_then(|b| b.get("type")).and_then(|t| t.get("generic")).and_then(Value::as_str) else { continue };
        for bound in predicate.get("bound_predicate").and_then(|b| b.get("bounds")).and_then(Value::as_array).into_iter().flatten() {
            if is_auto_trait_bound(bound) {
                continue;
            }
            let Some(trait_value) = bound.get("trait_bound").and_then(|b| b.get("trait")) else { continue };
            let path = trait_value.get("path").and_then(Value::as_str).unwrap_or("");
            let short = path.rsplit("::").next().unwrap_or(path);
            if matches!(short, "Fn" | "FnMut" | "FnOnce") {
                continue;
            }
            let args = bound_args(trait_value, short);
            if !args.is_empty() && !args.iter().any(|ty| matches!(ty, RnxTy::Unsupported(_))) {
                out.entry((name.to_string(), short.to_string())).or_insert_with(|| args.clone());
            }
        }
    }
    out
}

fn assoc_constraint_bindings(
    generics: Option<&Value>,
) -> BTreeMap<(String, String, String), RnxTy> {
    let mut out: BTreeMap<(String, String, String), RnxTy> = BTreeMap::new();
    let visit = |param: &str, trait_value: &Value, out: &mut BTreeMap<(String, String, String), RnxTy>| {
        let path = trait_value.get("path").and_then(Value::as_str).unwrap_or("");
        let short = path.rsplit("::").next().unwrap_or(path);
        if matches!(short, "Fn" | "FnMut" | "FnOnce") {
            return;
        }
        let Some(constraints) = trait_value
            .get("args")
            .and_then(|a| a.get("angle_bracketed"))
            .and_then(|a| a.get("constraints"))
            .and_then(Value::as_array)
        else {
            return;
        };
        for constraint in constraints {
            let Some(assoc) = constraint.get("name").and_then(Value::as_str) else { continue };
            let Some(ty) = constraint
                .get("binding")
                .and_then(|b| b.get("equality"))
                .and_then(|e| e.get("type"))
                .map(parse_ty)
            else {
                continue;
            };
            if matches!(ty, RnxTy::Unsupported(_)) {
                continue;
            }
            out.entry((param.to_string(), short.to_string(), assoc.to_string())).or_insert(ty);
        }
    };
    let Some(generics) = generics else { return out };
    if let Some(params) = generics.get("params").and_then(Value::as_array) {
        for param in params {
            let Some(name) = param.get("name").and_then(Value::as_str) else { continue };
            let bounds = param
                .get("kind")
                .and_then(|kind| kind.get("type"))
                .and_then(|ty| ty.get("bounds"))
                .and_then(Value::as_array);
            for bound in bounds.into_iter().flatten() {
                if is_auto_trait_bound(bound) {
                    continue;
                }
                if let Some(trait_value) = bound.get("trait_bound").and_then(|b| b.get("trait")) {
                    visit(name, trait_value, &mut out);
                }
            }
        }
    }
    if let Some(predicates) = generics.get("where_predicates").and_then(Value::as_array) {
        for predicate in predicates {
            let Some(name) = predicate.get("bound_predicate").and_then(|b| b.get("type")).and_then(|t| t.get("generic")).and_then(Value::as_str) else { continue };
            let bounds = predicate.get("bound_predicate").and_then(|b| b.get("bounds")).and_then(Value::as_array);
            for bound in bounds.into_iter().flatten() {
                if is_auto_trait_bound(bound) {
                    continue;
                }
                if let Some(trait_value) = bound.get("trait_bound").and_then(|b| b.get("trait")) {
                    visit(name, trait_value, &mut out);
                }
            }
        }
    }
    out
}

fn bound_args(trait_value: &Value, short: &str) -> Vec<RnxTy> {
    if short == "IntoIterator" {
        let direct = path_args(trait_value);
        if !direct.is_empty() {
            return direct;
        }
        return trait_value
            .get("args")
            .and_then(|a| a.get("angle_bracketed"))
            .and_then(|a| a.get("constraints"))
            .and_then(Value::as_array)
            .and_then(|list| list.iter().find(|c| c.get("name").and_then(Value::as_str) == Some("Item")))
            .and_then(|item| item.get("binding")?.get("equality")?.get("type").map(parse_ty))
            .map(|ty| vec![ty])
            .unwrap_or_default();
    }
    path_args(trait_value)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraitMethodDef {
    pub name: String,
    pub sig: FnSig,
    pub doc: String,
    pub callback_params: BTreeMap<String, RnxTy>,
    pub has_body: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TraitDef {
    pub crate_name: Option<String>,
    pub name: String,
    pub path: Vec<String>,
    pub rust_path: String,
    pub type_params: Vec<String>,
    pub type_param_defaults: Vec<Option<RnxTy>>,
    pub lifetimes: usize,
    pub methods: Vec<TraitMethodDef>,
    pub assoc_types: Vec<String>,
    pub supertraits: Vec<TraitBound>,
    pub doc: String,
}

pub fn parse_trait_defs(text: &str) -> Result<Vec<TraitDef>, String> {
    let resolved = external_resolved_root(text).map_err(|e| format!("invalid rustdoc JSON: {e}"))?;
    parse_trait_defs_from_resolved_root(resolved.as_value())
}

pub fn parse_trait_defs_from_value(mut root: Value) -> Result<Vec<TraitDef>, String> {
    resolve_external_type_paths(&mut root);
    parse_trait_defs_from_resolved_root(&root)
}

/// Both parses above sharing one owned root and one external-path
/// resolution pass, for callers that need trait defs and type-parameter
/// defaults from the same rustdoc document.
pub fn parse_trait_defs_and_defaults_from_value(
    mut root: Value,
) -> Result<(Vec<TraitDef>, BTreeMap<String, Vec<String>>), String> {
    resolve_external_type_paths(&mut root);
    Ok((
        parse_trait_defs_from_resolved_root(&root)?,
        parse_type_param_defaults_from_resolved_root(&root),
    ))
}

fn parse_trait_defs_from_resolved_root(root: &Value) -> Result<Vec<TraitDef>, String> {
    let Some(index) = root.get("index").and_then(Value::as_object) else {
        return Err("rustdoc JSON has no `index` object".to_string());
    };
    let paths = collect_public_paths(index, root.get("root").unwrap_or(&Value::Null));
    let aliases = type_aliases(index);
    let mut out = Vec::new();
    for (id, value) in index {
        if kind_of(value) != RustItemKind::Trait || !is_visible(value) {
            continue;
        }
        let Some(def) = value.get("inner").and_then(|inner| inner.get("trait")) else { continue };
        let Some(name) = value.get("name").and_then(Value::as_str) else { continue };
        let generic_param_values = def.get("generics").and_then(|generics| generics.get("params")).and_then(Value::as_array);
        let (type_params, lifetimes, unsupported) = generic_params(generic_param_values);
        let mut type_param_defaults: Vec<Option<RnxTy>> = generic_param_values.into_iter().flatten()
            .filter(|param| {
                let name = param.get("name").and_then(Value::as_str).unwrap_or("");
                !name.starts_with('\'')
                    && param.get("kind").and_then(|kind| kind.get("type")).is_some()
                    && !param.get("kind").and_then(|kind| kind.get("type")).and_then(Value::as_object)
                        .is_some_and(|ty| ty.get("is_synthetic").and_then(Value::as_bool).unwrap_or(false))
            })
            .map(|param| {
                param.get("kind").and_then(|kind| kind.get("type")).and_then(|ty| ty.get("default"))
                    .map(|default| {
                        let mut ty = parse_ty(default);
                        resolve_alias(&mut ty, &aliases);
                        ty
                    })
            })
            .collect();
        type_param_defaults.resize(type_params.len(), None);
        let mut methods = Vec::new();
        let mut assoc_types: Vec<String> = Vec::new();
        for method_id in def.get("items").and_then(Value::as_array).into_iter().flatten() {
            let Some(method) = id_of(method_id).and_then(|mid| index.get(&mid)) else { continue };
            if kind_of(method) != RustItemKind::Function {
                if method.get("inner").and_then(|inner| inner.get("assoc_type")).is_some()
                    && !is_hidden(method)
                    && let Some(assoc_name) = method.get("name").and_then(Value::as_str)
                {
                    assoc_types.push(assoc_name.to_string());
                }
                continue;
            }
            if is_hidden(method) {
                continue;
            }
            let Some(method_name) = method.get("name").and_then(Value::as_str) else { continue };
            let header = method.get("inner").and_then(|inner| inner.get("function")).and_then(|function| function.get("header"));
            if header.and_then(|h| h.get("is_unsafe")).and_then(Value::as_bool).unwrap_or(false)
                || header.and_then(|h| h.get("is_async")).and_then(Value::as_bool).unwrap_or(false)
            {
                continue;
            }
            let generics = method.get("inner").and_then(|inner| inner.get("function")).and_then(|function| function.get("generics"));
            let (method_type_params, _, method_unsupported) = generic_params(generics.and_then(|g| g.get("params")).and_then(Value::as_array));
            let callbacks = callback_bounds(generics);
            if method_unsupported || method_type_params.iter().any(|param| !callbacks.contains_key(param)) {
                continue;
            }
            let Some(mut sig) = typed_signature(method) else { continue };
            for (_, ty) in &mut sig.params {
                resolve_alias(ty, &aliases);
            }
            if let Some(ty) = sig.result.as_mut() {
                resolve_alias(ty, &aliases);
            }
            let has_body = method
                .get("inner")
                .and_then(|inner| inner.get("function"))
                .and_then(|function| function.get("has_body"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            methods.push(TraitMethodDef {
                name: method_name.to_string(),
                sig,
                doc: method.get("docs").and_then(Value::as_str).unwrap_or("").to_string(),
                callback_params: callback_bounds(generics),
                has_body,
            });
        }
        let path = paths.get(id).cloned().unwrap_or_else(|| vec![name.to_string()]);
        let rust_path = format!("crate::{}", path.join("::"));
        if unsupported {
            continue;
        }
        assoc_types.sort();
        assoc_types.dedup();
        out.push(TraitDef {
            crate_name: None,
            name: name.to_string(),
            path,
            rust_path,
            type_params,
            type_param_defaults,
            lifetimes,
            methods,
            assoc_types,
            supertraits: canonical_trait_bounds(
                def.get("bounds").and_then(Value::as_array).into_iter().flatten()
                    .filter_map(|bound| trait_bound_from_value(bound))
                    .filter(|bound| bound.short_name() != "Sized")
                    .collect(),
            ),
            doc: value.get("docs").and_then(Value::as_str).unwrap_or("").to_string(),
        });
    }
    out.sort_by(|a, b| a.path.cmp(&b.path).then(a.name.cmp(&b.name)));
    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DroppedItem {
    pub name: String,
    pub reason: String,
}

fn drop_record(dropped: &mut Vec<DroppedItem>, name: &str, reason: &str) {
    if !dropped.iter().any(|record| record.name == name && record.reason == reason) {
        dropped.push(DroppedItem { name: name.to_string(), reason: reason.to_string() });
    }
}

fn impl_info(
    index: &serde_json::Map<String, Value>,
    paths: &BTreeMap<String, Vec<String>>,
    canonical: &BTreeMap<String, Vec<String>>,
    has_root: bool,
    imp: &Value,
) -> Option<ImplInfo> {
    impl_info_dropped(index, paths, canonical, has_root, imp, None)
}

fn impl_info_dropped(
    index: &serde_json::Map<String, Value>,
    paths: &BTreeMap<String, Vec<String>>,
    canonical: &BTreeMap<String, Vec<String>>,
    has_root: bool,
    imp: &Value,
    mut dropped: Option<&mut Vec<DroppedItem>>,
) -> Option<ImplInfo> {
    if imp.get("trait").is_some_and(|value| !value.is_null()) {
        return None;
    }
    if imp.get("is_synthetic").and_then(Value::as_bool).unwrap_or(false) {
        return None;
    }
    let (type_params, lifetimes, unsupported) = impl_generic_params(imp);
    if unsupported {
        return None;
    }
    let ty = imp.get("for")?;
    let ty = ty.get("resolved_path").unwrap_or(ty);
    let raw = ty.get("path").and_then(Value::as_str).or_else(|| ty.get("name").and_then(Value::as_str))?;
    let owner = raw.rsplit("::").next().unwrap_or(raw).replace(['<', '>'], "");
    if owner.is_empty() {
        return None;
    }
    let mut owner_args = Vec::new();
    if let Some(args) = ty.get("args").and_then(|args| args.get("angle_bracketed")).and_then(|args| args.get("args")).and_then(Value::as_array) {
        for arg in args {
            if arg.get("lifetime").is_some() {
                owner_args.push("'static".to_string());
                continue;
            }
            if arg.get("type").and_then(|ty| ty.get("tuple")).and_then(Value::as_array).is_some_and(Vec::is_empty) {
                owner_args.push("()".to_string());
                continue;
            }
            let Some(name) = arg.get("type").and_then(|ty| ty.get("generic")).and_then(Value::as_str) else {
                if let Some(dropped) = dropped.as_deref_mut() {
                    drop_record(dropped, &owner, "inherent impl dropped: concrete owner type argument cannot be named");
                }
                return None;
            };
            if !type_params.iter().any(|param| param == name) {
                if let Some(dropped) = dropped.as_deref_mut() {
                    drop_record(dropped, &owner, "inherent impl dropped: concrete owner type argument cannot be named");
                }
                return None;
            }
            owner_args.push(name.to_string());
        }
    }
    let Some(id) = ty.get("id").and_then(id_of) else {
        if let Some(dropped) = dropped.as_deref_mut() {
            drop_record(dropped, &owner, "inherent impl dropped: owner id missing from rustdoc index");
        }
        return None;
    };
    if index.get(&id).is_none() {
        if let Some(dropped) = dropped.as_deref_mut() {
            drop_record(dropped, &owner, "inherent impl dropped: owner id missing from rustdoc index");
        }
        return None;
    }
    let path = paths.get(&id).cloned().unwrap_or_default();
    let canonical_path = canonical.get(&id).cloned().unwrap_or_default();
    if has_root && path.is_empty() && canonical_path.is_empty() {
        if let Some(dropped) = dropped.as_deref_mut() {
            drop_record(dropped, &owner, "inherent impl dropped: owner has no public path");
        }
        return None;
    }
    let effective_path = if path.is_empty() { canonical_path.clone() } else { path };
    Some(ImplInfo {
        owner_id: id,
        owner,
        path: effective_path,
        canonical_path,
        type_params,
        lifetimes,
        owner_args,
        bounds: generic_bounds(imp.get("generics")),
    })
}

fn impl_owner_and_method_ids(
    index: &serde_json::Map<String, Value>,
    paths: &BTreeMap<String, Vec<String>>,
    canonical: &BTreeMap<String, Vec<String>>,
    has_root: bool,
) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut owners = BTreeSet::new();
    let mut method_ids = BTreeSet::new();
    for value in index.values() {
        if let Some(imp) = value.get("inner").and_then(|inner| inner.get("impl")) {
            if let Some(info) = impl_info(index, paths, canonical, has_root, imp) {
                if let Some(methods) = imp.get("items").and_then(Value::as_array) {
                    for mid in methods {
                        if let Some(id) = id_of(mid) {
                            method_ids.insert(id);
                        }
                    }
                }
                owners.insert(info.owner);
            }
            continue;
        }
        let Some(def) = value.get("inner").and_then(|inner| inner.get("struct")) else { continue };
        let plain = def.get("kind").and_then(|kind| kind.get("plain"));
        let stripped = plain
            .and_then(|entry| entry.get("has_stripped_fields").or_else(|| entry.get("fields_stripped")))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let private_field = plain.and_then(|entry| entry.get("fields")).and_then(Value::as_array)
            .is_some_and(|fields| fields.iter().any(|field| {
                id_of(field)
                    .and_then(|id| index.get(&id))
                    .and_then(|item| item.get("visibility").and_then(Value::as_str))
                    != Some("public")
            }));
        if stripped || private_field {
            if let Some(name) = value.get("name").and_then(Value::as_str) {
                owners.insert(name.to_string());
            }
        }
    }
    (owners, method_ids)
}

fn method_items_for_impl_dropped(
    index: &serde_json::Map<String, Value>,
    imp: &Value,
    paths: &BTreeMap<String, Vec<String>>,
    canonical: &BTreeMap<String, Vec<String>>,
    has_root: bool,
    dropped: Option<&mut Vec<DroppedItem>>,
) -> Vec<RustItem> {
    let mut out = Vec::new();
    let Some(info) = impl_info_dropped(index, paths, canonical, has_root, imp, dropped) else { return out };
    let Some(methods) = imp.get("items").and_then(Value::as_array) else { return out };
            for mid in methods {
                let Some(id) = id_of(mid) else { continue };
                let Some(item) = index.get(&id) else { continue };
                if !is_visible(item) {
                    continue;
                }
                let fname = item.get("name").and_then(Value::as_str).unwrap_or("");
                let kind = kind_of(item);
                if kind != RustItemKind::Function && kind != RustItemKind::Method {
                    continue;
                }
                let doc = item.get("docs").and_then(Value::as_str).unwrap_or("").to_string();
                let signature = signature_of(item, fname, kind);
                let fn_generics = item
                    .get("inner")
                    .and_then(|inner| inner.get("function"))
                    .and_then(|function| function.get("generics"))
                    .and_then(|generics| generics.get("params"))
                    .and_then(Value::as_array);
                let (fn_type_params, _, _) = generic_params(fn_generics);
                let def_path = if !info.path.is_empty() {
                    info.path.clone()
                } else if !info.canonical_path.is_empty() {
                    info.canonical_path.clone()
                } else {
                    rust_def_path(item)
                };
                let (boxed, persistent) = callback_retention(item);
                out.push(RustItem {
                    name: fname.to_string(),
                    path: info.path.clone(),
                    owner: Some(info.owner.clone()),
                    owner_args: info.owner_args.clone(),
                    impl_trait: None,
                    kind: RustItemKind::Method,
                    doc,
                    signature,
                    typed_signature: typed_signature(item),
                    shape: None,
                    is_generic: !info.type_params.is_empty() || !fn_type_params.is_empty(),
                    is_async: is_async_fn(item),
                    type_params: info.type_params.clone(),
                    fn_type_params,
                    generic_lifetimes: info.lifetimes,
                    impl_bounds: info.bounds.clone(),
                    callback_params: callback_bounds(item.get("inner").and_then(|inner| inner.get("function")).and_then(|function| function.get("generics"))),
                    boxed_callback_params: boxed,
                    persistent_callback_params: persistent,
                    trait_bounds: foreign_trait_bounds(item.get("inner").and_then(|inner| inner.get("function")).and_then(|function| function.get("generics"))),
                    trait_bound_args: foreign_trait_bound_args(item.get("inner").and_then(|inner| inner.get("function")).and_then(|function| function.get("generics"))),
                    assoc_bindings: assoc_constraint_bindings(item.get("inner").and_then(|inner| inner.get("function")).and_then(|function| function.get("generics"))),
                    trait_impls: Arc::new(BTreeSet::new()),
                    default_impl_paths: Arc::new(BTreeSet::new()),
                trait_assoc_impls: Arc::new(BTreeMap::new()),
                deref_targets: BTreeSet::new(),
                forwarded_owner: None,
                    alias_target: None,
                    rust_def_path: def_path,
                    item_id: id,
                    owner_id: Some(info.owner_id.clone()),
                    routed_path: Vec::new(),
                    reachable: true,
                });
            }
    out
}

fn method_items_dropped(
    index: &serde_json::Map<String, Value>,
    paths: &BTreeMap<String, Vec<String>>,
    canonical: &BTreeMap<String, Vec<String>>,
    has_root: bool,
    mut dropped: Option<&mut Vec<DroppedItem>>,
) -> (Vec<RustItem>, Option<Vec<DroppedItem>>) {
    let impls: Vec<&Value> = index
        .values()
        .filter_map(|value| value.get("inner").and_then(|inner| inner.get("impl")))
        .collect();
    let parallel = impls.len() >= 64
        && crate::config::resolve::current().jobs().unwrap_or(usize::MAX) > 1;
    let mut out = Vec::new();
    let mut collected: Vec<DroppedItem> = Vec::new();
    if parallel {
        use rayon::prelude::*;
        let parts: Vec<(Vec<RustItem>, Vec<DroppedItem>)> = impls
            .par_iter()
            .map(|imp| {
                let mut local: Vec<DroppedItem> = Vec::new();
                let items = method_items_for_impl_dropped(index, imp, paths, canonical, has_root, Some(&mut local));
                (items, local)
            })
            .collect();
        for (part, dropped_part) in parts {
            out.extend(part);
            collected.extend(dropped_part);
        }
    } else {
        for imp in impls {
            out.extend(method_items_for_impl_dropped(index, imp, paths, canonical, has_root, Some(&mut collected)));
        }
    }
    if let Some(dropped) = dropped.as_deref_mut() {
        for record in collected {
            if !dropped.contains(&record) {
                dropped.push(record);
            }
        }
        (out, None)
    } else {
        (out, Some(collected))
    }
}

fn collect_impl_maps(
    index: &serde_json::Map<String, Value>,
) -> (
    BTreeMap<(String, String, String), RnxTy>,
    BTreeSet<(String, String)>,
    BTreeMap<(String, String, String), String>,
    BTreeMap<String, BTreeSet<String>>,
) {
    let mut bindings: BTreeMap<(String, String, String), RnxTy> = BTreeMap::new();
    let mut trait_impls: BTreeSet<(String, String)> = BTreeSet::new();
    let mut trait_assoc_impls: BTreeMap<(String, String, String), String> = BTreeMap::new();
    let mut deref_targets: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for value in index.values() {
        let Some(imp) = value.get("inner").and_then(|inner| inner.get("impl")) else { continue };
        if let Some(trait_path) = imp.get("trait").and_then(|t| t.get("path")).and_then(Value::as_str) {
            let trait_name = trait_path.rsplit("::").next().unwrap_or(trait_path).to_string();
            let ty = imp.get("for").unwrap_or(&Value::Null);
            let ty = ty.get("resolved_path").unwrap_or(ty);
            if let Some(primitive) = ty.get("primitive").and_then(Value::as_str) {
                trait_impls.insert((trait_name, primitive.to_string()));
            } else if let Some(generic) = ty.get("generic").and_then(Value::as_str) {
                if generic != "Self" && blanket_impl_bounds_are_scalar_safe(imp, generic) {
                    trait_impls.insert((trait_name, "*".to_string()));
                }
            } else if let Some(path) = ty.get("path").and_then(Value::as_str) {
                trait_impls.insert((trait_name, path.rsplit("::").next().unwrap_or(path).to_string()));
            }
        }
        let Some(trait_value) = imp.get("trait").filter(|value| !value.is_null()) else { continue };
        let trait_path = trait_value.get("path").and_then(Value::as_str).unwrap_or("");
        let trait_short = trait_path.rsplit("::").next().unwrap_or(trait_path).to_string();
        let ty = imp.get("for").unwrap_or(&Value::Null);
        let ty = ty.get("resolved_path").unwrap_or(ty);
        let owner_id = ty.get("id").and_then(id_of);
        let owner = ty.get("path").and_then(Value::as_str)
            .or_else(|| ty.get("name").and_then(Value::as_str))
            .map(|path| path.rsplit("::").next().unwrap_or(path).replace(['<', '>'], ""));
        let is_deref = matches!(trait_path.rsplit("::").next(), Some("Deref" | "DerefMut"));
        let needs_assoc_types = owner_id.is_some()
            || matches!(&owner, Some(owner) if !owner.is_empty())
            || (is_deref && owner.is_some());
        if !needs_assoc_types {
            continue;
        }
        let assoc_types = impl_associated_types(index, imp);
        if let Some(owner_id) = &owner_id {
            for (assoc, bound) in &assoc_types {
                if matches!(bound, RnxTy::Unsupported(_)) {
                    continue;
                }
                bindings
                    .entry((owner_id.clone(), trait_short.clone(), assoc.clone()))
                    .or_insert_with(|| bound.clone());
            }
        }
        if let Some(owner) = &owner {
            if !owner.is_empty() {
                for (assoc, bound) in &assoc_types {
                    if matches!(bound, RnxTy::Unsupported(_)) {
                        continue;
                    }
                    trait_assoc_impls
                        .entry((trait_short.clone(), owner.clone(), assoc.clone()))
                        .or_insert_with(|| bound.ty_text());
                }
            }
            if is_deref {
                if let Some(target) = assoc_types.get("Target") {
                    deref_targets.entry(owner.clone()).or_default().insert(target.ty_text());
                }
            }
        }
    }
    (bindings, trait_impls, trait_assoc_impls, deref_targets)
}

fn resolve_concrete_projections(
    ty: &mut RnxTy,
    bindings: &BTreeMap<(String, String, String), RnxTy>,
    owner_ids: &BTreeMap<String, String>,
    depth: usize,
) {
    if depth > 8 {
        return;
    }
    match ty {
        RnxTy::Assoc { self_ty, trait_path, name, .. } => {
            resolve_concrete_projections(self_ty, bindings, owner_ids, depth + 1);
            let trait_short = trait_path.last().cloned().unwrap_or_default();
            let replacement = match self_ty.as_ref() {
                RnxTy::Named { path, .. } => path
                    .last()
                    .and_then(|last| owner_ids.get(last))
                    .and_then(|id| bindings.get(&(id.clone(), trait_short.clone(), name.clone()))),
                _ => None,
            };
            if let Some(replacement) = replacement.cloned() {
                *ty = replacement;
                resolve_concrete_projections(ty, bindings, owner_ids, depth + 1);
            }
        }
        RnxTy::Slice(inner) | RnxTy::Vec(inner) | RnxTy::Option(inner) | RnxTy::Future(inner)
        | RnxTy::Iterator(inner) | RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. }
        | RnxTy::Array(inner, _) => resolve_concrete_projections(inner, bindings, owner_ids, depth),
        RnxTy::Result(ok, err) => {
            resolve_concrete_projections(ok, bindings, owner_ids, depth);
            resolve_concrete_projections(err, bindings, owner_ids, depth);
        }
        RnxTy::Tuple(items) => {
            for item in items {
                resolve_concrete_projections(item, bindings, owner_ids, depth);
            }
        }
        RnxTy::Named { args, .. } => {
            for arg in args {
                resolve_concrete_projections(arg, bindings, owner_ids, depth);
            }
        }
        RnxTy::Callback { inputs, output, .. } => {
            for input in inputs {
                resolve_concrete_projections(input, bindings, owner_ids, depth);
            }
            if let Some(output) = output {
                resolve_concrete_projections(output, bindings, owner_ids, depth);
            }
        }
        RnxTy::ImplTrait { traits, target, .. } => { for arg in traits.iter_mut().flat_map(|b| b.args.iter_mut()) { resolve_concrete_projections(arg, bindings, owner_ids, depth); } resolve_concrete_projections(target, bindings, owner_ids, depth); },
        _ => {}
    }
}

struct TraitImplInfo {
    owner_id: String,
    owner: String,
    path: Vec<String>,
    trait_path: String,
    type_params: Vec<String>,
    lifetimes: usize,
    bounds: Vec<(String, Vec<String>)>,
    associated_types: BTreeMap<String, RnxTy>,
}

fn impl_associated_types(index: &serde_json::Map<String, Value>, imp: &Value) -> BTreeMap<String, RnxTy> {
    let mut out = BTreeMap::new();
    if let Some(params) = imp.get("generics").and_then(|g| g.get("params")).and_then(Value::as_array) {
        for param in params {
            let Some(name) = param.get("name").and_then(Value::as_str) else { continue };
            let Some(binding) = param.get("kind").and_then(|k| k.get("type")).and_then(|t| t.get("binding"))
                .and_then(|b| b.get("equality")).and_then(|e| e.get("type")) else { continue };
            out.insert(name.to_string(), parse_ty(binding));
        }
    }
    if let Some(items) = imp.get("items").and_then(Value::as_array) {
        for id in items {
            let Some(id) = id_of(id) else { continue };
            let Some(item) = index.get(&id) else { continue };
            let Some(name) = item.get("name").and_then(Value::as_str) else { continue };
            let Some(ty) = item.get("inner").and_then(|i| i.get("assoc_type")).and_then(|a| a.get("type")) else { continue };
            out.insert(name.to_string(), parse_ty(ty));
        }
    }
    out
}

fn substitute_associated_types(ty: &mut RnxTy, bindings: &BTreeMap<String, RnxTy>) {
    if let RnxTy::Named { path, .. } = ty
        && path.first().map(String::as_str) == Some("Self")
        && path.len() > 1
        && let Some(replacement) = bindings.get(&path[1..].join("::"))
    {
        *ty = replacement.clone();
        return;
    }
    if let RnxTy::Assoc { self_ty, name, .. } = ty
        && matches!(self_ty.as_ref(), RnxTy::Named { path, .. } if path.last().map(String::as_str) == Some("Self"))
        && let Some(replacement) = bindings.get(name)
    {
        *ty = replacement.clone();
        return;
    }
    match ty {
        RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } | RnxTy::Slice(inner)
        | RnxTy::Vec(inner) | RnxTy::Option(inner) | RnxTy::Future(inner) | RnxTy::Iterator(inner)
        | RnxTy::Array(inner, _) => substitute_associated_types(inner, bindings),
        RnxTy::Result(ok, err) => {
            substitute_associated_types(ok, bindings);
            substitute_associated_types(err, bindings);
        }
        RnxTy::Tuple(items) => for item in items { substitute_associated_types(item, bindings); },
        RnxTy::Named { args, .. } => for arg in args { substitute_associated_types(arg, bindings); },
        RnxTy::Assoc { self_ty, trait_args, args, .. } => {
            substitute_associated_types(self_ty, bindings);
            for arg in trait_args.iter_mut().chain(args.iter_mut()) {
                substitute_associated_types(arg, bindings);
            }
        }
        RnxTy::Callback { inputs, output, .. } => {
            for input in inputs {
                substitute_associated_types(input, bindings);
            }
            if let Some(output) = output {
                substitute_associated_types(output, bindings);
            }
        }
        RnxTy::ImplTrait { traits, target, .. } => { for arg in traits.iter_mut().flat_map(|b| b.args.iter_mut()) { substitute_associated_types(arg, bindings); } substitute_associated_types(target, bindings); },
        _ => {}
    }
}

fn opaque_struct_owners(index: &serde_json::Map<String, Value>) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for value in index.values() {
        let stripped = value.get("inner").and_then(|inner| inner.get("struct"))
            .and_then(|structure| structure.get("kind"))
            .and_then(|kind| kind.get("plain"))
            .and_then(|plain| plain.get("has_stripped_fields"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if stripped && let Some(name) = value.get("name").and_then(Value::as_str) {
            out.insert(name.to_string());
        }
    }
    out
}

fn handle_shaped_trait_impl(
    index: &serde_json::Map<String, Value>,
    imp: &Value,
    opaque_owners: &BTreeSet<String>,
) -> bool {
    let Some(owner_value) = imp.get("for") else { return false; };
    let owner_value = owner_value.get("resolved_path").unwrap_or(owner_value);
    let Some(owner_name) = owner_value.get("path").and_then(Value::as_str)
        .or_else(|| owner_value.get("name").and_then(Value::as_str)) else { return false; };
    let owner_name = owner_name.rsplit("::").next().unwrap_or(owner_name).replace(['<', '>'], "");
    let opaque_owner = opaque_owners.contains(&owner_name);
    if !opaque_owner {
        return false;
    }
    let Some(methods) = imp.get("items").and_then(Value::as_array) else { return false; };
    methods.iter().any(|method_id| {
        let Some(id) = id_of(method_id) else { return false; };
        let Some(method) = index.get(&id) else { return false; };
        let Some(output) = method.get("inner")
            .and_then(|inner| inner.get("function"))
            .and_then(|function| function.get("sig"))
            .and_then(|sig| sig.get("output")) else { return false; };
        matches!(parse_ty(output), RnxTy::Result(ok, _) if matches!(*ok, RnxTy::Named { ref path, .. } if path.len() > 1))
    })
}

fn trait_impl_info(
    index: &serde_json::Map<String, Value>,
    paths: &BTreeMap<String, Vec<String>>,
    canonical: &BTreeMap<String, Vec<String>>,
    has_root: bool,
    imp: &Value,
    opaque_owners: &BTreeSet<String>,
) -> Option<TraitImplInfo> {
    trait_impl_info_dropped(index, paths, canonical, has_root, imp, opaque_owners, None)
}

fn trait_impl_info_dropped(
    index: &serde_json::Map<String, Value>,
    paths: &BTreeMap<String, Vec<String>>,
    canonical: &BTreeMap<String, Vec<String>>,
    has_root: bool,
    imp: &Value,
    opaque_owners: &BTreeSet<String>,
    mut dropped: Option<&mut Vec<DroppedItem>>,
) -> Option<TraitImplInfo> {
    let trait_value = imp.get("trait")?;
    if trait_value.is_null() || imp.get("is_synthetic").and_then(Value::as_bool).unwrap_or(false) {
        return None;
    }
    let trait_path = trait_value.get("path").and_then(Value::as_str).unwrap_or("");
    if trait_path.is_empty() || trait_path.rsplit("::").next() == Some("Drop") {
        return None;
    }
    let is_default = trait_path.rsplit("::").next() == Some("Default");
    let local_trait = trait_value.get("id")
        .and_then(id_of)
        .and_then(|id| paths.get(&id).or_else(|| canonical.get(&id)));
    let local = local_trait.is_some();
    let iter_trait = matches!(trait_path.rsplit("::").next(), Some("Iterator" | "IntoIterator" | "ExactSizeIterator" | "DoubleEndedIterator"));
    let handle_trait = !local && !is_default && !iter_trait && handle_shaped_trait_impl(index, imp, opaque_owners);
    if !local && !is_default && !iter_trait && !handle_trait {
        return None;
    }
    let trait_path = if is_default {
        "std::default::Default".to_string()
    } else if iter_trait && !local {
        format!("core::iter::{}", trait_path.rsplit("::").next().unwrap_or(&trait_path))
    } else if handle_trait {
        let trait_id = trait_value.get("id").and_then(id_of);
        trait_id.clone().and_then(|id| canonical.get(&id))
            .or_else(|| trait_id.and_then(|id| paths.get(&id)))
            .map(|path| path.join("::"))
            .unwrap_or_else(|| trait_path.to_string())
    } else if local {
        let full = local_trait.map(|path| path.join("::"));
        full.filter(|path| path.contains("::")).map(|path| format!("crate::{path}")).unwrap_or_else(|| trait_path.to_string())
    } else {
        trait_path.to_string()
    };
    let ty = imp.get("for")?;
    let ty = ty.get("resolved_path").unwrap_or(ty);
    let raw = ty.get("path").and_then(Value::as_str)
        .or_else(|| ty.get("name").and_then(Value::as_str))
        .or_else(|| ty.get("generic").and_then(Value::as_str))?;
    let owner = raw.rsplit("::").next().unwrap_or(raw).replace(['<', '>'], "");
    if owner.is_empty() {
        return None;
    }
    let (mut type_params, lifetimes, unsupported) = impl_generic_params(imp);
    if unsupported || lifetimes > 0 {
        return None;
    }
    if imp.get("blanket_impl").is_some_and(|value| !value.is_null()) {
        type_params.clear();
    }
    if let Some(args) = ty.get("args").and_then(|args| args.get("angle_bracketed")).and_then(|args| args.get("args")).and_then(Value::as_array) {
        for arg in args {
            let Some(name) = arg.get("type").and_then(|ty| ty.get("generic")).and_then(Value::as_str) else {
                if let Some(dropped) = dropped.as_deref_mut() {
                    drop_record(dropped, &owner, "trait impl dropped: concrete owner type argument cannot be named");
                }
                return None;
            };
            if !type_params.iter().any(|param| param == name) {
                if let Some(dropped) = dropped.as_deref_mut() {
                    drop_record(dropped, &owner, "trait impl dropped: concrete owner type argument cannot be named");
                }
                return None;
            }
        }
    }
    let (id, path) = match ty.get("id").and_then(id_of) {
        Some(id) => {
            let p = paths.get(&id).or_else(|| canonical.get(&id)).cloned().unwrap_or_default();
            if has_root && p.is_empty() {
                if let Some(dropped) = dropped.as_deref_mut() {
                    drop_record(dropped, &owner, "trait impl dropped: owner has no public path");
                }
                return None;
            }
            (id, p)
        }
        None if ty.get("generic").is_some() => (String::new(), Vec::new()),
        None => {
            if let Some(dropped) = dropped.as_deref_mut() {
                drop_record(dropped, &owner, "trait impl dropped: owner id missing from rustdoc index");
            }
            return None;
        }
    };
    let _ = index;
    Some(TraitImplInfo {
        owner_id: id,
        owner,
        path,
        trait_path: trait_path.to_string(),
        type_params,
        lifetimes,
        bounds: generic_bounds(imp.get("generics")),
        associated_types: impl_associated_types(index, imp),
    })
}

fn trait_method_ids(
    index: &serde_json::Map<String, Value>,
    paths: &BTreeMap<String, Vec<String>>,
    canonical: &BTreeMap<String, Vec<String>>,
    has_root: bool,
    opaque_owners: &BTreeSet<String>,
) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for value in index.values() {
        let Some(imp) = value.get("inner").and_then(|inner| inner.get("impl")) else { continue };
        if trait_impl_info(index, paths, canonical, has_root, imp, opaque_owners).is_none() {
            continue;
        }
        let Some(methods) = imp.get("items").and_then(Value::as_array) else { continue };
        for mid in methods {
            if let Some(id) = id_of(mid) {
                out.insert(id);
            }
        }
    }
    out
}

fn trait_method_items_for_impl(
    index: &serde_json::Map<String, Value>,
    paths: &BTreeMap<String, Vec<String>>,
    canonical: &BTreeMap<String, Vec<String>>,
    has_root: bool,
    class_owners: &BTreeSet<String>,
    opaque_owners: &BTreeSet<String>,
    imp: Option<&Value>,
) -> (Vec<((String, String, String, String), RustItem)>, Vec<DroppedItem>) {
    let mut collected: Vec<((String, String, String, String), RustItem)> = Vec::new();
    let mut local_dropped: Vec<DroppedItem> = Vec::new();
    let Some(imp) = imp else { return (collected, local_dropped) };
    let Some(info) = trait_impl_info_dropped(index, paths, canonical, has_root, imp, opaque_owners, Some(&mut local_dropped)) else { return (collected, local_dropped) };
    if !class_owners.contains(&info.owner) {
        return (collected, local_dropped);
    }
    let Some(methods) = imp.get("items").and_then(Value::as_array) else { return (collected, local_dropped) };
    for mid in methods {
        let Some(id) = id_of(mid) else { continue };
        let Some(item) = index.get(&id) else { continue };
        if is_hidden(item) {
            continue;
        }
        let name = item.get("name").and_then(Value::as_str).unwrap_or("");
        let kind = kind_of(item);
        if kind != RustItemKind::Function && kind != RustItemKind::Method {
            continue;
        }
        let key = (info.owner_id.clone(), info.owner.clone(), info.trait_path.clone(), name.to_string());
        let fn_generics = item
            .get("inner")
            .and_then(|inner| inner.get("function"))
            .and_then(|function| function.get("generics"))
            .and_then(|generics| generics.get("params"))
            .and_then(Value::as_array);
        let (fn_type_params, _, _) = generic_params(fn_generics);
        let mut sig = typed_signature(item);
        if let Some(sig) = sig.as_mut() {
            for (_, ty) in &mut sig.params {
                substitute_associated_types(ty, &info.associated_types);
            }
            if let Some(result) = sig.result.as_mut() {
                substitute_associated_types(result, &info.associated_types);
            }
        }
        let (boxed, persistent) = callback_retention(item);
        collected.push((key, RustItem {
            name: name.to_string(),
            typed_signature: sig,
            shape: None,
            path: info.path.clone(),
            owner: Some(info.owner.clone()),
            impl_trait: Some(info.trait_path.clone()),
            kind: RustItemKind::Method,
            doc: item.get("docs").and_then(Value::as_str).unwrap_or("").to_string(),
            signature: signature_of(item, name, kind),
            is_generic: !info.type_params.is_empty() || !fn_type_params.is_empty(),
            is_async: is_async_fn(item),
            type_params: info.type_params.clone(),
            fn_type_params,
            generic_lifetimes: info.lifetimes,
            impl_bounds: info.bounds.clone(),
            callback_params: callback_bounds(item.get("inner").and_then(|inner| inner.get("function")).and_then(|function| function.get("generics"))),
            boxed_callback_params: boxed,
            persistent_callback_params: persistent,
            trait_bounds: foreign_trait_bounds(item.get("inner").and_then(|inner| inner.get("function")).and_then(|function| function.get("generics"))),
            trait_bound_args: foreign_trait_bound_args(item.get("inner").and_then(|inner| inner.get("function")).and_then(|function| function.get("generics"))),
            assoc_bindings: assoc_constraint_bindings(item.get("inner").and_then(|inner| inner.get("function")).and_then(|function| function.get("generics"))),
            trait_impls: Arc::new(BTreeSet::new()),
            default_impl_paths: Arc::new(BTreeSet::new()),
        trait_assoc_impls: Arc::new(BTreeMap::new()),
        deref_targets: BTreeSet::new(),
        forwarded_owner: None,
            alias_target: None,
            owner_args: Vec::new(),
            rust_def_path: if info.path.is_empty() { rust_def_path(item) } else { info.path.clone() },
            routed_path: Vec::new(),
            item_id: id,
            owner_id: (!info.owner_id.is_empty()).then_some(info.owner_id.clone()),
            reachable: true,
        }));
    }
    (collected, local_dropped)
}

fn trait_method_items_dropped(
    index: &serde_json::Map<String, Value>,
    paths: &BTreeMap<String, Vec<String>>,
    canonical: &BTreeMap<String, Vec<String>>,
    has_root: bool,
    class_owners: &BTreeSet<String>,
    opaque_owners: &BTreeSet<String>,
    mut dropped: Option<&mut Vec<DroppedItem>>,
) -> (Vec<RustItem>, Option<Vec<DroppedItem>>) {
    let impls: Vec<Option<&Value>> = index
        .values()
        .map(|value| value.get("inner").and_then(|inner| inner.get("impl")))
        .collect();
    let parallel = impls.len() >= 64
        && crate::config::resolve::current().jobs().unwrap_or(usize::MAX) > 1;
    let mut out = Vec::new();
    let mut seen: BTreeSet<(String, String, String, String)> = BTreeSet::new();
    if parallel {
        use rayon::prelude::*;
        let parts: Vec<(Vec<((String, String, String, String), RustItem)>, Vec<DroppedItem>)> = impls
            .par_iter()
            .map(|imp| trait_method_items_for_impl(index, paths, canonical, has_root, class_owners, &opaque_owners, *imp))
            .collect();
        for (part, dropped_part) in parts {
            if let Some(dropped) = dropped.as_deref_mut() {
                for record in dropped_part {
                    if !dropped.contains(&record) {
                        dropped.push(record);
                    }
                }
            }
            for (key, item) in part {
                if seen.insert(key) {
                    out.push(item);
                }
            }
        }
        return (out, None);
    }
    for imp in impls {
        let (part, dropped_part) = trait_method_items_for_impl(index, paths, canonical, has_root, class_owners, &opaque_owners, imp);
        if let Some(dropped) = dropped.as_deref_mut() {
            for record in dropped_part {
                if !dropped.contains(&record) {
                    dropped.push(record);
                }
            }
        }
        for (key, item) in part {
            if seen.insert(key) {
                out.push(item);
            }
        }
    }
    (out, None)
}

fn kind_of(value: &Value) -> RustItemKind {
    let key = value
        .get("inner")
        .and_then(Value::as_object)
        .and_then(|inner| inner.keys().next().map(String::as_str))
        .or_else(|| {
            value
                .get("kind")
                .and_then(Value::as_object)
                .and_then(|kind| kind.keys().next().map(String::as_str))
        })
        .unwrap_or("");
    match key {
        "function" => {
            let is_method = value
                .get("inner")
                .and_then(|i| i.get("function"))
                .and_then(|f| f.get("header"))
                .and_then(|h| h.get("is_method").or_else(|| h.get("method")))
                .is_some();
            if is_method { RustItemKind::Method } else { RustItemKind::Function }
        }
        "struct" => RustItemKind::Struct,
        "enum" => RustItemKind::Enum,
        "trait" => RustItemKind::Trait,
        "const" => RustItemKind::Constant,
        "type_alias" => RustItemKind::TypeAlias,
        "module" => RustItemKind::Module,
        _ => RustItemKind::Other,
    }
}

fn is_hidden(value: &Value) -> bool {
    value
        .get("attrs")
        .and_then(Value::as_array)
        .is_some_and(|attrs| {
            attrs.iter().any(|attr| {
                attr.as_str().is_some_and(|s| s.contains("doc(hidden)"))
                    || attr.get("other").and_then(Value::as_str).is_some_and(|s| s.contains("doc(hidden)"))
            })
        })
}

fn is_visible(value: &Value) -> bool {
    value.get("visibility").and_then(Value::as_str) == Some("public") && !is_hidden(value)
}

fn render_type(value: &Value) -> String {
    if let Some(primitive) = value.get("primitive").and_then(Value::as_str) {
        return primitive.to_string();
    }
    if let Some(generic) = value.get("generic").and_then(Value::as_str) {
        return generic.to_string();
    }
    if let Some(path) = value.get("resolved_path") {
        let name = path.get("name").and_then(Value::as_str).unwrap_or("_").to_string();
        let args = path
            .get("args")
            .and_then(|a| a.get("angle_bracketed"))
            .and_then(|a| a.get("args"))
            .and_then(Value::as_array);
        if let Some(args) = args {
            let rendered: Vec<String> = args
                .iter()
                .filter_map(|arg| arg.get("type").and_then(render_type_checked))
                .collect();
            if !rendered.is_empty() {
                return format!("{name}<{}>", rendered.join(", "));
            }
        }
        return name;
    }
    if let Some(tuple) = value.get("tuple").and_then(Value::as_array) {
        let parts: Vec<String> = tuple.iter().map(render_type).collect();
        return format!("({})", parts.join(", "));
    }
    if let Some(slice) = value.get("slice") {
        return format!("[{}]", render_type(slice));
    }
    if let Some(array) = value.get("array") {
        let inner = array.get("type").map(render_type).unwrap_or_default();
        let len = array.get("len").and_then(Value::as_str).unwrap_or("_");
        return format!("[{inner}; {len}]");
    }
    if let Some(reference) = value.get("ref").or_else(|| value.get("borrowed_ref")) {
        let inner = reference.get("type").map(render_type).unwrap_or_default();
        let mutable = reference.get("mutability").and_then(Value::as_str) == Some("mut");
        let lifetime = reference
            .get("lifetime")
            .and_then(Value::as_str)
            .map(|l| format!("{l} "))
            .unwrap_or_default();
        return format!("&{lifetime}{}{inner}", if mutable { "mut " } else { "" });
    }
    if let Some(pointer) = value.get("raw_pointer") {
        let inner = pointer.get("type").map(render_type).unwrap_or_default();
        let mutable = pointer.get("is_mutable").and_then(Value::as_bool)
            .unwrap_or_else(|| pointer.get("mutability").and_then(Value::as_str) == Some("mut"));
        return format!("*{} {inner}", if mutable { "mut" } else { "const" });
    }
    "_".to_string()
}

fn render_type_checked(value: &Value) -> Option<String> {
    if value.is_null() {
        None
    } else {
        Some(render_type(value))
    }
}

fn is_async_fn(value: &Value) -> bool {
    let function = value.get("inner").and_then(|i| i.get("function"));
    if function
        .and_then(|f| f.get("header"))
        .and_then(|h| h.get("is_async"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return true;
    }
    function
        .and_then(|f| f.get("sig"))
        .and_then(|s| s.get("output"))
        .and_then(parse_impl_future_output)
        .is_some()
}

fn signature_of(value: &Value, name: &str, kind: RustItemKind) -> Option<String> {
    if !matches!(kind, RustItemKind::Function | RustItemKind::Method) {
        return None;
    }
    let function = value.get("inner")?.get("function")?;
    let decl = function.get("sig").or_else(|| function.get("decl"))?;
    let inputs = decl.get("inputs").and_then(Value::as_array)?;
    let params: Vec<String> = inputs
        .iter()
        .filter_map(|input| {
            let pair = input.as_array()?;
            let param = pair.first()?.as_str()?;
            let ty = pair.get(1).map(render_type).unwrap_or_default();
            Some(format!("{param}: {ty}"))
        })
        .collect();
    let output = match decl.get("output") {
        Some(Value::Null) | None => String::new(),
        Some(ty) => format!(" -> {}", render_type(ty)),
    };
    Some(format!("fn {name}({}){output}", params.join(", ")))
}

fn rust_def_path(value: &Value) -> Vec<String> {
    let Some(name) = value.get("name").and_then(Value::as_str) else { return Vec::new(); };
    let file = value.get("span").and_then(|span| span.get("filename")).and_then(Value::as_str).unwrap_or("");
    let Some(index) = file.rfind("/src/") else { return vec![name.to_string()]; };
    let mut parts: Vec<String> = file[index + 5..].split('/').filter_map(|part| {
        if part.is_empty() || part == "lib.rs" || part == "mod.rs" { None } else { Some(part.trim_end_matches(".rs").to_string()) }
    }).collect();
    parts.push(name.to_string());
    parts
}

fn collect_default_impl_paths(
    index: &serde_json::Map<String, Value>,
    paths: &BTreeMap<String, Vec<String>>,
    canonical: &BTreeMap<String, Vec<String>>,
    crate_name: &str,
) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for value in index.values() {
        let Some(imp) = value.get("inner").and_then(|inner| inner.get("impl")) else { continue };
        let Some(trait_path) = imp.get("trait").and_then(|trait_value| trait_value.get("path")).and_then(Value::as_str) else { continue };
        if trait_path.rsplit("::").next() != Some("Default") {
            continue;
        }
        let for_ty = imp.get("for").unwrap_or(&Value::Null);
        let resolved = for_ty.get("resolved_path").unwrap_or(for_ty);
        if resolved.get("primitive").is_some() || resolved.get("generic").is_some() {
            continue;
        }
        let Some(path) = resolved.get("path").and_then(Value::as_str) else { continue };
        let id = resolved.get("id").and_then(id_of);
        let full = id
            .and_then(|id| paths.get(&id).or_else(|| canonical.get(&id)))
            .filter(|segments| !segments.is_empty())
            .map(|segments| segments.join("::"))
            .unwrap_or_else(|| path.strip_prefix("crate::").unwrap_or(path).to_string());
        let mut full = full.split('<').next().unwrap_or(&full).trim().to_string();
        if !crate_name.is_empty()
            && !full.is_empty()
            && full != crate_name
            && !full.starts_with(&format!("{crate_name}::"))
        {
            full = format!("{crate_name}::{full}");
        }
        if !full.is_empty() {
            out.insert(full);
        }
    }
    out
}

pub fn default_impl_path_matches(rust_path: &str, defaults: &BTreeSet<String>) -> bool {
    let raw = rust_path.trim().trim_start_matches("::");
    let had_crate_root = raw.strip_prefix("crate::").is_some();
    let segments: Vec<&str> = raw
        .split('<')
        .next()
        .unwrap_or(raw)
        .split("::")
        .filter(|part| !part.is_empty() && *part != "crate")
        .collect();
    if segments.is_empty() {
        return false;
    }
    let mut candidates: Vec<&[&str]> = vec![&segments];
    if had_crate_root && segments.len() > 1 {
        candidates.push(&segments[1..]);
    }
    for default in defaults {
        let default_segments: Vec<&str> = default
            .split('<')
            .next()
            .unwrap_or(default)
            .split("::")
            .filter(|part| !part.is_empty())
            .collect();
        if default_segments.is_empty() {
            continue;
        }
        if let Some(crate_name) = default_segments.first()
            && default_segments.len() > 1
            && let Some(position) = segments.iter().position(|segment| segment == crate_name)
        {
            let after_crate = &segments[position + 1..];
            let rest = &default_segments[1..];
            if after_crate == rest
                || (after_crate.len() <= rest.len()
                    && rest[rest.len() - after_crate.len()..] == *after_crate)
            {
                return true;
            }
        }
        for candidate in &candidates {
            if candidate.is_empty() {
                continue;
            }
            if *candidate == default_segments.as_slice() {
                return true;
            }
            if default_segments.len() >= 2
                && candidate.len() >= default_segments.len()
                && candidate[candidate.len() - default_segments.len()..] == default_segments[..]
            {
                return true;
            }
            if default_segments.len() >= 2
                && default_segments.len() >= candidate.len()
                && default_segments[default_segments.len() - candidate.len()..] == **candidate
            {
                return true;
            }
        }
    }
    false
}

fn type_aliases(index: &serde_json::Map<String, Value>) -> BTreeMap<String, (Vec<String>, RnxTy)> {
    type_aliases_with_paths(index, None, None)
}

fn type_aliases_with_paths(
    index: &serde_json::Map<String, Value>,
    paths: Option<&BTreeMap<String, Vec<String>>>,
    canonical: Option<&BTreeMap<String, Vec<String>>>,
) -> BTreeMap<String, (Vec<String>, RnxTy)> {
    let mut out = BTreeMap::new();
    for (id, value) in index {
        let Some(alias) = value.get("inner").and_then(|inner| inner.get("type_alias")) else { continue };
        let Some(name) = value.get("name").and_then(Value::as_str) else { continue };
        let (params, _, _) = generic_params(alias.get("generics").and_then(|g| g.get("params")).and_then(Value::as_array));
        if let Some(ty) = alias.get("type").map(parse_ty) {
            let qualified = match &ty {
                RnxTy::Named { path, .. } if path.len() > 1 => format!("{}::{}", path.join("::"), name),
                _ => name.to_string(),
            };
            if !out.contains_key(name) {
                out.insert(name.to_string(), (params.clone(), ty.clone()));
            }
            if qualified != name {
                out.insert(qualified, (params.clone(), ty.clone()));
            }
            for map in [paths, canonical].into_iter().flatten() {
                if let Some(parts) = map.get(id) {
                    if !parts.is_empty() {
                        let full = parts.join("::");
                        out.entry(full.clone()).or_insert_with(|| (params.clone(), ty.clone()));
                        out.entry(format!("crate::{full}")).or_insert_with(|| (params.clone(), ty.clone()));
                    }
                }
            }
            let def_parts = rust_def_path(value);
            if def_parts.len() > 1 {
                let full = def_parts.join("::");
                out.entry(full.clone()).or_insert_with(|| (params.clone(), ty.clone()));
                out.entry(format!("crate::{full}")).or_insert_with(|| (params, ty));
            }
        }
    }
    out
}

fn alias_substitute(ty: &mut RnxTy, params: &[String], args: &[RnxTy]) {
    if let RnxTy::Named { path, args: _ } = ty {
        if path.len() == 1 {
            if let Some(index) = params.iter().position(|p| p == &path[0]) {
                if let Some(replacement) = args.get(index) {
                    *ty = replacement.clone();
                    return;
                }
            }
        }
    }
    match ty {
        RnxTy::Named { args: inner_args, .. } => for arg in inner_args { alias_substitute(arg, params, args); },
        RnxTy::Slice(inner) | RnxTy::Vec(inner) | RnxTy::Option(inner) | RnxTy::Future(inner) | RnxTy::Iterator(inner)
        | RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } => alias_substitute(inner, params, args),
        RnxTy::Callback { inputs, output, .. } => {
            for ty in inputs { alias_substitute(ty, params, args); }
            if let Some(ty) = output { alias_substitute(ty, params, args); }
        }
        RnxTy::Array(inner, _) => alias_substitute(inner, params, args),
        RnxTy::Result(ok, err) => { alias_substitute(ok, params, args); alias_substitute(err, params, args); },
        RnxTy::Tuple(items) => for item in items { alias_substitute(item, params, args); },
        _ => {}
    }
}

fn resolve_alias(ty: &mut RnxTy, aliases: &BTreeMap<String, (Vec<String>, RnxTy)>) {
    resolve_alias_inner(ty, aliases, 0, &BTreeSet::new());
}

fn resolve_alias_except(ty: &mut RnxTy, aliases: &BTreeMap<String, (Vec<String>, RnxTy)>, skip_names: &BTreeSet<String>) {
    resolve_alias_inner(ty, aliases, 0, skip_names);
}

fn resolve_alias_inner(ty: &mut RnxTy, aliases: &BTreeMap<String, (Vec<String>, RnxTy)>, depth: usize, skip_names: &BTreeSet<String>) {
    if depth > 8 || aliases.is_empty() {
        return;
    }
    if let RnxTy::Named { path, args } = ty {
        let bare_guarded = (path.len() == 1 && skip_names.contains(&path[0]))
            || (path.len() == 2 && path[0] == "crate" && skip_names.contains(&path[1]));
        let joined: String;
        let resolved = if bare_guarded {
            None
        } else if path.len() == 1 {
            aliases.get(path[0].as_str())
        } else {
            joined = path.join("::");
            aliases.get(joined.as_str()).or_else(|| {
                if path.len() == 2 && path[0] == "crate" {
                    aliases.get(path[1].as_str())
                } else {
                    None
                }
            })
        };
        if let Some((params, target)) = resolved {
            if params.len() == args.len() {
                let mut concrete = target.clone();
                alias_substitute(&mut concrete, params, args);
                *ty = concrete;
                resolve_alias_inner(ty, aliases, depth + 1, skip_names);
                return;
            }
        }
    }
    match ty {
        RnxTy::Named { args: inner_args, .. } => for arg in inner_args { resolve_alias_inner(arg, aliases, depth + 1, skip_names); },
        RnxTy::Slice(inner) | RnxTy::Vec(inner) | RnxTy::Option(inner) | RnxTy::Future(inner) | RnxTy::Iterator(inner)
        | RnxTy::Ref { inner, .. } | RnxTy::Ptr { inner, .. } => resolve_alias_inner(inner, aliases, depth + 1, skip_names),
        RnxTy::Callback { inputs, output, .. } => {
            for ty in inputs { resolve_alias_inner(ty, aliases, depth + 1, skip_names); }
            if let Some(ty) = output { resolve_alias_inner(ty, aliases, depth + 1, skip_names); }
        }
        RnxTy::Array(inner, _) => resolve_alias_inner(inner, aliases, depth + 1, skip_names),
        RnxTy::Result(ok, err) => {
            resolve_alias_inner(ok, aliases, depth + 1, skip_names);
            resolve_alias_inner(err, aliases, depth + 1, skip_names);
        }
        RnxTy::Tuple(items) => for item in items { resolve_alias_inner(item, aliases, depth + 1, skip_names); },
        _ => {}
    }
}

fn blanket_impl_bounds_are_scalar_safe(imp: &Value, generic: &str) -> bool {
    const SCALAR_SAFE: [&str; 22] = [
        "Send", "Sync", "Sized", "Unpin", "Static", "Clone", "Copy", "Debug",
        "Default", "PartialEq", "Eq", "PartialOrd", "Ord", "Hash", "Display", "ToString",
        "AsRef", "AsMut", "From", "Into", "Deref", "DerefMut",
    ];
    let mut safe = true;
    let mut check_bounds = |bounds: Option<&Vec<Value>>| {
        for bound in bounds.into_iter().flatten() {
            if let Some(path) = bound.get("trait_bound").and_then(|b| b.get("trait")).and_then(|t| t.get("path")).and_then(Value::as_str) {
                let short = path.rsplit("::").next().unwrap_or(path);
                if !SCALAR_SAFE.contains(&short) {
                    safe = false;
                }
            }
        }
    };
    let generics = imp.get("generics");
    if let Some(params) = generics.and_then(|g| g.get("params")).and_then(Value::as_array) {
        for param in params {
            if param.get("name").and_then(Value::as_str) == Some(generic) {
                check_bounds(param.get("kind").and_then(|k| k.get("type")).and_then(|t| t.get("bounds")).and_then(Value::as_array));
            }
        }
    }
    if let Some(predicates) = generics.and_then(|g| g.get("where_predicates")).and_then(Value::as_array) {
        for predicate in predicates {
            let bound_predicate = predicate.get("bound_predicate");
            if bound_predicate.and_then(|b| b.get("type")).and_then(|t| t.get("generic")).and_then(Value::as_str) == Some(generic) {
                check_bounds(bound_predicate.and_then(|b| b.get("bounds")).and_then(Value::as_array));
            }
        }
    }
    safe
}

fn rewrite_resolved_paths(value: &mut Value, qualified: &BTreeMap<String, String>) {
    match value {
        Value::Object(map) => {
            if let Some(path) = map.get_mut("resolved_path").and_then(Value::as_object_mut) {
                let full = match path.get("id") {
                    Some(Value::String(id)) => qualified.get(id.as_str()).cloned(),
                    Some(id) => id_of(id).and_then(|key| qualified.get(&key).cloned()),
                    None => None,
                };
                if let Some(full) = full {
                    match path.get_mut("path") {
                        Some(slot) => *slot = Value::String(full),
                        None => {
                            path.insert("path".to_string(), Value::String(full));
                        }
                    }
                }
            }
            for child in map.values_mut() {
                rewrite_resolved_paths(child, qualified);
            }
        }
        Value::Array(items) => {
            for item in items {
                rewrite_resolved_paths(item, qualified);
            }
        }
        _ => {}
    }
}

fn external_qualified_paths(root: &Value) -> BTreeMap<String, String> {
    let mut qualified: BTreeMap<String, String> = BTreeMap::new();
    let (Some(paths), Some(external)) = (
        root.get("paths").and_then(Value::as_object),
        root.get("external_crates").and_then(Value::as_object),
    ) else {
        return qualified;
    };
    for (id, entry) in paths {
        let Some(crate_id) = entry.get("crate_id").and_then(Value::as_u64) else { continue };
        if crate_id == 0 {
            continue;
        }
        let crate_name = external
            .get(&crate_id.to_string())
            .and_then(|info| info.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if crate_name.is_empty() {
            continue;
        }
        let Some(segments) = entry.get("path").and_then(Value::as_array) else { continue };
        let mut segments = segments.iter().filter_map(Value::as_str);
        if segments.next() != Some(crate_name) {
            continue;
        }
        let mut full = crate_name.to_string();
        for segment in segments {
            full.push_str("::");
            full.push_str(segment);
        }
        qualified.insert(id.clone(), full);
    }
    qualified
}

fn resolve_external_type_paths(root: &mut Value) {
    let qualified = external_qualified_paths(root);
    if !qualified.is_empty() {
        rewrite_resolved_paths(root, &qualified);
    }
}

fn parse_main_item(
    id: &str,
    value: &Value,
    index: &serde_json::Map<String, Value>,
    impls: &BitflagsIndex,
    paths: &BTreeMap<String, Vec<String>>,
    canonical: &BTreeMap<String, Vec<String>>,
    aliases: &BTreeMap<String, (Vec<String>, RnxTy)>,
    method_ids: &BTreeSet<String>,
    has_root: bool,
) -> Option<RustItem> {
    if !is_visible(value) || method_ids.contains(id) {
        return None;
    }
    if value
        .get("inner")
        .and_then(|i| i.get("function"))
        .and_then(|f| f.get("sig"))
        .and_then(|sig| sig.get("inputs"))
        .and_then(Value::as_array)
        .and_then(|inputs| inputs.first())
        .and_then(|input| input.as_array())
        .and_then(|pair| pair.first())
        .and_then(Value::as_str)
        == Some("self")
    {
        return None;
    }
    let Some(name) = value.get("name").and_then(Value::as_str) else { return None };
    let kind = kind_of(value);
    let doc = value.get("docs").and_then(Value::as_str).unwrap_or("").to_string();
    let signature = signature_of(value, name, kind);
    let params = value
        .get("inner")
        .and_then(|i| i.get("function"))
        .and_then(|f| f.get("generics"))
        .and_then(|g| g.get("params"))
        .and_then(Value::as_array);
    let (type_params, _, _) = generic_params(params);
    let is_generic = !type_params.is_empty();
    let (_, shape_lifetimes) = shape_generic_params(value);
    let reachable = !has_root || paths.contains_key(id) || canonical.contains_key(id);
    let (boxed, persistent) = callback_retention(value);
    Some(RustItem {
        name: name.to_string(),
        path: paths.get(id).cloned().unwrap_or_default(),
        owner: None,
        impl_trait: None,
        kind,
        doc,
        signature,
        typed_signature: typed_signature(value),
        shape: shape_of(id, index, impls, value, &aliases),
        is_generic,
        is_async: is_async_fn(value),
        type_params,
        fn_type_params: Vec::new(),
        generic_lifetimes: shape_lifetimes,
        impl_bounds: generic_bounds(value.get("inner").and_then(|inner| inner.get("function")).and_then(|function| function.get("generics"))),
        callback_params: callback_bounds(value.get("inner").and_then(|inner| inner.get("function")).and_then(|function| function.get("generics"))),
        boxed_callback_params: boxed,
        persistent_callback_params: persistent,
        trait_bounds: foreign_trait_bounds(value.get("inner").and_then(|inner| inner.get("function")).and_then(|function| function.get("generics"))),
        trait_bound_args: foreign_trait_bound_args(value.get("inner").and_then(|inner| inner.get("function")).and_then(|function| function.get("generics"))),
        assoc_bindings: assoc_constraint_bindings(value.get("inner").and_then(|inner| inner.get("function")).and_then(|function| function.get("generics"))),
        trait_impls: Arc::new(BTreeSet::new()),
        default_impl_paths: Arc::new(BTreeSet::new()),
        trait_assoc_impls: Arc::new(BTreeMap::new()),
        deref_targets: BTreeSet::new(),
        forwarded_owner: None,
        alias_target: None,
        owner_args: Vec::new(),
        rust_def_path: canonical.get(id).cloned().unwrap_or_else(|| rust_def_path(value)),
        item_id: id.to_string(),
        routed_path: Vec::new(),
        owner_id: None,
        reachable,
    })
}

pub fn parse_rustdoc_json(text: &str) -> Result<Vec<RustItem>, String> {
    parse_rustdoc_json_inner(text).map(|(items, _)| items)
}

pub fn parse_rustdoc_json_with_dropped(text: &str) -> Result<(Vec<RustItem>, Vec<DroppedItem>), String> {
    parse_rustdoc_json_inner(text)
}

fn parse_timing_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("RNX_TIMING").is_some())
}

fn parse_timing_point(label: &str, entries: usize, bytes: usize, started: std::time::Instant) {
    if parse_timing_enabled() {
        eprintln!("[rnx-timing] rustdoc-json {label} entries={entries} bytes={bytes}: {:.3}s", started.elapsed().as_secs_f64());
    }
}

fn parse_rustdoc_json_inner(text: &str) -> Result<(Vec<RustItem>, Vec<DroppedItem>), String> {
    let json_started = std::time::Instant::now();
    let Some((root, paths, canonical, has_root)) =
        fully_resolved_root(text).map_err(|e| format!("invalid rustdoc JSON: {e}"))?
    else {
        return Err("rustdoc JSON has no `index` object".to_string());
    };
    let json_entries = root.as_value().get("index").and_then(Value::as_object).map(|index| index.len()).unwrap_or(0);
    parse_timing_point("json+external-rewrite", json_entries, text.len(), json_started);
    let paths_started = std::time::Instant::now();
    parse_timing_point("paths", json_entries, text.len(), paths_started);
    let rewrite_started = std::time::Instant::now();
    parse_timing_point("local-rewrite", json_entries, text.len(), rewrite_started);
    let impl_scan_started = std::time::Instant::now();
    let Some(index) = root.as_value().get("index").and_then(Value::as_object) else {
        return Err("rustdoc JSON has no `index` object".to_string());
    };
    let opaque_owners = opaque_struct_owners(index);
    let (class_owners, mut method_ids) = impl_owner_and_method_ids(index, &paths, &canonical, has_root);
    method_ids.extend(trait_method_ids(index, &paths, &canonical, has_root, &opaque_owners));
    let aliases = type_aliases_with_paths(index, Some(&paths), Some(&canonical));
    let impls = BitflagsIndex::build(index);
    parse_timing_point("impl-scan+aliases", json_entries, text.len(), impl_scan_started);
    let main_items_started = std::time::Instant::now();
    const PARALLEL_PARSE_MIN_BYTES: usize = 1 << 20;
    let parallel_items = text.len() >= PARALLEL_PARSE_MIN_BYTES
        && crate::config::resolve::current().jobs().unwrap_or(usize::MAX) > 1;
    let mut items = Vec::new();
    if parallel_items {
        use rayon::prelude::*;
        let entries: Vec<(&String, &Value)> = index.iter().collect();
        let owned: Vec<Option<RustItem>> = entries
            .par_iter()
            .map(|(id, value)| parse_main_item(id, value, index, &impls, &paths, &canonical, &aliases, &method_ids, has_root))
            .collect();
        items.extend(owned.into_iter().flatten());
    }
    if !parallel_items {
        for (id, value) in index.iter() {
            if let Some(item) = parse_main_item(id, value, index, &impls, &paths, &canonical, &aliases, &method_ids, has_root) {
                items.push(item);
            }
        }
    }
    parse_timing_point("main-items", json_entries, text.len(), main_items_started);
    let method_items_started = std::time::Instant::now();
    let mut dropped: Vec<DroppedItem> = Vec::new();
    let (method_items_out, _) = method_items_dropped(index, &paths, &canonical, has_root, Some(&mut dropped));
    items.extend(method_items_out);
    parse_timing_point("method-items", json_entries, text.len(), method_items_started);
    let trait_items_started = std::time::Instant::now();
    let (trait_items_out, _) = trait_method_items_dropped(index, &paths, &canonical, has_root, &class_owners, &opaque_owners, Some(&mut dropped));
    items.extend(trait_items_out);
    parse_timing_point("trait-items", json_entries, text.len(), trait_items_started);
    let collects_started = std::time::Instant::now();
    let (assoc_bindings, trait_impls_set, trait_assoc_impls_map, deref_targets) = collect_impl_maps(index);
    let root_id = root.as_value().get("root").and_then(id_of);
    let crate_name = root_id
        .and_then(|id| index.get(&id))
        .and_then(|item| item.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let default_impl_paths = Arc::new(collect_default_impl_paths(index, &paths, &canonical, crate_name));
    let owner_ids: BTreeMap<String, String> = items
        .iter()
        .filter(|item| item.owner.is_none() && !item.item_id.is_empty())
        .map(|item| (item.name.clone(), item.item_id.clone()))
        .collect();
    for item in &mut items {
        if let Some(sig) = item.typed_signature.as_mut() {
            for (_, ty) in sig.params.iter_mut() {
                resolve_concrete_projections(ty, &assoc_bindings, &owner_ids, 0);
            }
            if let Some(ty) = sig.result.as_mut() {
                resolve_concrete_projections(ty, &assoc_bindings, &owner_ids, 0);
            }
        }
        if let Some(shape) = item.shape.as_mut() {
            match shape {
                TypeShape::Struct { fields, .. } => {
                    for (_, ty) in fields {
                        resolve_concrete_projections(ty, &assoc_bindings, &owner_ids, 0);
                    }
                }
                TypeShape::BitFlags { bits, .. } => resolve_concrete_projections(bits, &assoc_bindings, &owner_ids, 0),
                TypeShape::Enum { variants, .. } => {
                    for (_, fields) in variants {
                        for ty in fields {
                            resolve_concrete_projections(ty, &assoc_bindings, &owner_ids, 0);
                        }
                    }
                }
            }
        }
    }
    parse_timing_point("assoc+projection", json_entries, text.len(), collects_started);
    let impl_collects_started = std::time::Instant::now();
    let trait_impls = Arc::new(trait_impls_set);
    let trait_assoc_impls = Arc::new(trait_assoc_impls_map);
    parse_timing_point("impl-collects", json_entries, text.len(), impl_collects_started);
    let final_started = std::time::Instant::now();
    for item in &mut items {
        item.trait_impls = trait_impls.clone();
        item.default_impl_paths = default_impl_paths.clone();
        item.trait_assoc_impls = trait_assoc_impls.clone();
        if let Some(targets) = deref_targets.get(&item.name) {
            item.deref_targets = targets.clone();
        }
        if item.kind == RustItemKind::TypeAlias
            && let Some((_, target)) = aliases.get(&item.name)
        {
            item.alias_target = Some(target.ty_text());
        }
        if let Some(sig) = item.typed_signature.as_mut() {
            for (param_name, ty) in &mut sig.params {
                let was_cb = matches!(ty, RnxTy::Callback { .. });
                resolve_alias(ty, &aliases);
                if !was_cb
                    && matches!(
                        ty,
                        RnxTy::Callback {
                            kind: CallbackKind::Fn | CallbackKind::FnMut | CallbackKind::FnOnce,
                            ..
                        }
                    )
                {
                    item.boxed_callback_params.insert(param_name.clone());
                    item.persistent_callback_params.insert(param_name.clone());
                }
            }
            if let Some(ty) = sig.result.as_mut() {
                resolve_alias(ty, &aliases);
            }
        }
        for args in item.trait_bound_args.values_mut() {
            for ty in args {
                resolve_alias(ty, &aliases);
            }
        }
        for ty in item.assoc_bindings.values_mut() {
            resolve_alias(ty, &aliases);
        }
        if let Some(shape) = item.shape.as_mut() {
            match shape {
                TypeShape::Struct { fields, .. } => for (_, ty) in fields { resolve_alias(ty, &aliases); },
                TypeShape::BitFlags { bits, .. } => resolve_alias(bits, &aliases),
                TypeShape::Enum { variants, .. } => for (_, fields) in variants { for ty in fields { resolve_alias(ty, &aliases); } },
            }
        }
    }
    items.sort_by(|a, b| {
        a.path.cmp(&b.path)
            .then(a.kind_rank().cmp(&b.kind_rank()))
            .then(a.name.cmp(&b.name))
            .then(a.owner.cmp(&b.owner))
    });
    parse_timing_point("final-mutations+sort", json_entries, text.len(), final_started);
    Ok((items, dropped))
}

fn default_type_text(ty: &RnxTy) -> Option<String> {
    match ty {
        RnxTy::I8 => Some("i8".into()),
        RnxTy::I16 => Some("i16".into()),
        RnxTy::I32 => Some("i32".into()),
        RnxTy::I64 => Some("i64".into()),
        RnxTy::Isize => Some("isize".into()),
        RnxTy::U8 => Some("u8".into()),
        RnxTy::U16 => Some("u16".into()),
        RnxTy::U32 => Some("u32".into()),
        RnxTy::U64 => Some("u64".into()),
        RnxTy::Usize => Some("usize".into()),
        RnxTy::Bool => Some("bool".into()),
        RnxTy::Char => Some("char".into()),
        RnxTy::F32 => Some("f32".into()),
        RnxTy::F64 => Some("f64".into()),
        RnxTy::Str => Some("String".into()),
        RnxTy::Array(inner, _) if matches!(inner.as_ref(), RnxTy::U8) => Some("i32".into()),
        RnxTy::Named { path, args } if args.is_empty() => Some(path.join("::")),
        _ => None,
    }
}

/// Concrete Rust type tuples taken from the default type parameters declared
/// in rustdoc JSON. An item contributes a tuple only when every one of its
/// type parameters has a default that rnx can name as a Rust type path. These
/// defaults let the bridge instantiate generic Rust APIs without the project
/// declaring monomorphs by hand.
pub fn parse_type_param_defaults(text: &str) -> BTreeMap<String, Vec<String>> {
    match external_resolved_root(text) {
        Ok(resolved) => parse_type_param_defaults_from_resolved_root(resolved.as_value()),
        Err(_) => BTreeMap::new(),
    }
}

pub fn parse_type_param_defaults_from_value(mut root: Value) -> BTreeMap<String, Vec<String>> {
    resolve_external_type_paths(&mut root);
    parse_type_param_defaults_from_resolved_root(&root)
}

fn parse_type_param_defaults_from_resolved_root(root: &Value) -> BTreeMap<String, Vec<String>> {
    let Some(index) = root.get("index").and_then(Value::as_object) else {
        return BTreeMap::new();
    };
    let aliases = type_aliases(index);
    let mut out = BTreeMap::new();
    for value in index.values() {
        if !is_visible(value) {
            continue;
        }
        let Some(name) = value.get("name").and_then(Value::as_str) else { continue };
        if name.is_empty() {
            continue;
        }
        let generics = value
            .get("inner")
            .and_then(|inner| inner.get("struct").or_else(|| inner.get("enum")).or_else(|| inner.get("function")))
            .and_then(|item| item.get("generics"))
            .and_then(|generics| generics.get("params"))
            .and_then(Value::as_array);
        let Some(params) = generics else { continue };
        let mut tuple = Vec::new();
        let mut complete = true;
        for param in params {
            if param.get("name").and_then(Value::as_str).is_some_and(|name| name.starts_with('\'')) {
                continue;
            }
            let Some(kind) = param.get("kind").and_then(|kind| kind.get("type")) else { continue };
            if kind.get("is_synthetic").and_then(Value::as_bool).unwrap_or(false) {
                continue;
            }
            let Some(default) = kind.get("default") else {
                complete = false;
                break;
            };
            let mut ty = parse_ty(default);
            resolve_alias(&mut ty, &aliases);
            let Some(rendered) = default_type_text(&ty) else {
                complete = false;
                break;
            };
            tuple.push(rendered);
        }
        if complete && !tuple.is_empty() {
            out.insert(name.to_string(), tuple);
        }
    }
    out
}

impl RustItemKind {
    fn rank(self) -> u8 {
        match self {
            RustItemKind::Struct | RustItemKind::Enum | RustItemKind::Trait | RustItemKind::TypeAlias => 0,
            RustItemKind::Function | RustItemKind::Method => 1,
            RustItemKind::Constant => 2,
            RustItemKind::Module => 3,
            RustItemKind::Other => 4,
        }
    }
}

impl RustItem {
    fn kind_rank(&self) -> u8 {
        self.kind.rank()
    }
}

pub fn docs_to_rnx(doc: &str) -> String {
    let cleaned = doc.replace("*/", "* /");
    let mut out = String::from("/**\n");
    for line in cleaned.lines() {
        out.push_str(" * ");
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out.push_str(" */\n");
    out
}

fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

pub fn rnx_ident(name: &str) -> String {
    if name == "new" {
        return "create".to_string();
    }
    if crate::token::keyword(name).is_some() {
        format!("{name}_")
    } else {
        name.to_string()
    }
}

pub fn rnx_function_name(rust: &str) -> String {
    let mut parts = rust.split('_').filter(|p| !p.is_empty());
    let Some(first) = parts.next() else {
        return rnx_ident(rust);
    };
    let mut out = first.to_string();
    for part in parts {
        out.push_str(&capitalize(part));
    }
    rnx_ident(&out)
}

pub fn rnx_type_name(rust: &str) -> String {
    let base = rust.split('<').next().unwrap_or(rust);
    let cleaned: String = base
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    let out: String = cleaned.split('_').filter(|p| !p.is_empty()).map(capitalize).collect();
    rnx_ident(&out)
}

pub fn monomorph_suffix(base: &str, type_names: &[&str]) -> String {
    let mut out = base.to_string();
    for ty in type_names {
        out.push_str(&rnx_type_name(ty));
    }
    out
}

fn pascal_ident(name: &str) -> Option<String> {
    let first = name.chars().next()?;
    if !first.is_ascii_alphabetic()
        || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return None;
    }
    Some(format!("{}{}", first.to_ascii_uppercase(), &name[first.len_utf8()..]))
}

pub fn specialization_type_name(rust: &str) -> Option<String> {
    let rust = rust.trim();
    let primitive = match rust {
        "i8" => "Int8",
        "i16" => "Int16",
        "i32" => "Int32",
        "i64" | "isize" => "Int64",
        "u8" => "UInt8",
        "u16" => "UInt16",
        "u32" => "UInt32",
        "u64" | "usize" => "UInt64",
        "f32" => "Float32",
        "f64" => "Float",
        "bool" => "Bool",
        "char" => "Int",
        "str" | "String" => "String",
        _ => "",
    };
    if !primitive.is_empty() {
        return Some(primitive.to_string());
    }
    let (base, args) = match rust.find('<') {
        Some(start) => {
            let end = rust.rfind('>')?;
            (&rust[..start], Some(&rust[start + 1..end]))
        }
        None => (rust, None),
    };
    let mut out = pascal_ident(base.rsplit("::").next().unwrap_or(base))?;
    if let Some(args) = args {
        let mut depth = 0usize;
        let mut current = String::new();
        let mut parts = Vec::new();
        for ch in args.chars() {
            match ch {
                '<' => { depth += 1; current.push(ch); }
                '>' => { depth = depth.saturating_sub(1); current.push(ch); }
                ',' if depth == 0 => { parts.push(std::mem::take(&mut current)); }
                _ => current.push(ch),
            }
        }
        if !current.trim().is_empty() { parts.push(current); }
        if parts.is_empty() { return None; }
        for part in parts {
            out.push_str(&specialization_type_name(part.trim())?);
        }
    }
    Some(out)
}

pub fn canonical_specialization_name(name: &str) -> String {
    match name.rsplit('.').next().unwrap_or(name) {
        "Int" => "Int64".to_string(),
        "UInt" => "UInt64".to_string(),
        other => other.to_string(),
    }
}

pub fn dedupe_names(names: Vec<String>) -> Vec<String> {
    let mut seen: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    names
        .into_iter()
        .map(|name| {
            let count = seen.entry(name.clone()).or_insert(0);
            let suffix = if *count == 0 {
                String::new()
            } else {
                count.to_string()
            };
            *count += 1;
            format!("{name}{suffix}")
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn deref_targets_come_from_the_associated_type() {
        let json = r##"{
          "format_version": 60,
          "index": {
            "0:1": {"id": "0:1", "name": "BufferView", "visibility": "public",
                    "inner": {"struct": {"kind": {"plain": {}}, "generics": {"params": []}, "fields": [], "fields_stripped": true}}},
            "0:2": {"id": "0:2", "name": "Target", "visibility": "default",
                    "inner": {"assoc_type": {"generics": {"params": []}, "type": {"slice": {"primitive": "u8"}}}}},
            "0:3": {"id": "0:3", "name": "impl", "visibility": "public",
                    "inner": {"impl": {"trait": {"path": "core::ops::deref::Deref"},
                                       "for": {"resolved_path": {"path": "BufferView", "id": "0:1"}},
                                       "items": ["0:2"], "generics": {"params": []}}}}
          }
        }"##;
        let items = parse_rustdoc_json(json).unwrap();
        let view = items.iter().find(|item| item.name == "BufferView").unwrap();
        assert!(view.deref_targets.contains("[U8]"), "{:?}", view.deref_targets);
    }

    #[test]
    fn declared_bitflags_promotes_stripped_tuple_struct() {
        let json = r##"{
          "format_version": 61,
          "index": {
            "0:1": {
              "id": "0:1", "name": "Flags", "visibility": "public",
              "inner": {"struct": {"kind": {"tuple": [null]}, "generics": {"params": []}}}
            },
            "0:2": {
              "id": "0:2", "name": "READ", "visibility": "public",
              "inner": {"assoc_const": {"type": {"generic": "Self"}, "value": "_"}}
            },
            "0:3": {
              "id": "0:3", "name": "impl", "visibility": "public",
              "inner": {"impl": {"for": {"resolved_path": {"path": "Flags", "id": "0:1"}}, "items": ["0:2"]}}
            }
          }
        }"##;
        let mut items = parse_rustdoc_json(json).unwrap();
        let names = BTreeSet::from(["Flags".to_string()]);
        promote_declared_bitflags(json, &names, &mut items);
        let flags = items.iter().find(|item| item.name == "Flags").unwrap();
        assert!(matches!(flags.shape, Some(TypeShape::BitFlags { .. })), "{:?}", flags.shape);
    }

    use super::*;

    const JSON: &str = r##"{
      "format_version": 1,
      "index": {
        "0:1": {
          "id": "0:1", "name": "request_device", "visibility": "public",
          "kind": {"function": null}, "attrs": [], "docs": "Requests a `Device`.\n\nReturns a future.",
          "inner": {"function": {"decl": {
            "inputs": [["adapter", {"primitive": "u32"}], ["label", {"resolved_path": {"name": "String", "id": "0:2"}}]],
            "output": {"resolved_path": {"name": "Device", "id": "0:3"}}
          }, "generics": {}, "header": {}}}
        },
        "0:2": {
          "id": "0:2", "name": "Device", "visibility": "public",
          "kind": {"struct": null}, "attrs": [], "docs": "A GPU device."
        },
        "0:3": {
          "id": "0:3", "name": "internal_secret", "visibility": "public",
          "kind": {"function": null}, "attrs": ["#[doc(hidden)]"], "docs": "Hidden."
        },
        "0:4": {
          "id": "0:4", "name": "private_fn", "visibility": "crate",
          "kind": {"function": null}, "attrs": [], "docs": "Not public."
        },
        "0:5": {
          "id": "0:5", "name": "send", "visibility": "public",
          "kind": {"function": null}, "attrs": [], "docs": "Sends a value.",
          "inner": {"function": {
            "decl": {"inputs": [["value", {"generic": "T"}]], "output": null},
            "generics": {}, "header": {"method": "send"}
          }}
        }
      }
    }"##;

    fn bitflags_doc(bits: &str) -> String {
        format!(r##"{{
          "root": "0:1",
          "index": {{
            "0:1": {{ "id": "0:1", "name": "probe", "visibility": "public", "kind": {{"module": null}},
              "inner": {{"module": {{"items": ["0:2"]}}}} }},
            "0:2": {{ "id": "0:2", "name": "Perm", "visibility": "public", "kind": {{"struct": null}},
              "inner": {{"struct": {{"kind": {{"tuple": ["0:3"]}}, "generics": {{"params": []}}, "impls": ["0:4"]}}}} }},
            "0:3": {{ "id": "0:3", "name": null, "visibility": "default",
              "inner": {{"struct_field": {{"primitive": "{bits}"}}}} }},
            "0:4": {{ "id": "0:4", "name": null, "visibility": "default",
              "inner": {{"impl": {{"trait": null, "generics": {{"params": []}},
                "for": {{"resolved_path": {{"path": "Perm", "id": "0:2"}}}},
                "items": ["0:5", "0:6", "0:7", "0:8"]}}}} }},
            "0:5": {{ "id": "0:5", "name": "READ", "visibility": "public",
              "inner": {{"constant": {{"type": {{"primitive": "{bits}"}}, "const": {{"expression": "_", "value": null}}}}}} }},
            "0:6": {{ "id": "0:6", "name": "WRITE", "visibility": "public",
              "inner": {{"constant": {{"type": {{"primitive": "{bits}"}}, "const": {{"expression": "_", "value": null}}}}}} }},
            "0:7": {{ "id": "0:7", "name": "bits", "visibility": "public",
              "inner": {{"function": {{"sig": {{"inputs": [{{"name": "self"}}],
                "output": {{"primitive": "{bits}"}}}}}}}} }},
            "0:8": {{ "id": "0:8", "name": "from_bits_truncate", "visibility": "public",
              "inner": {{"function": {{"sig": {{"inputs": [{{"name": "bits"}}],
                "output": {{"resolved_path": {{"path": "Perm", "id": "0:2"}}}}}}}}}} }}
          }}
        }}"##)
    }

    #[test]
    fn bitflags_shape_uses_the_tuple_field_width() {
        for (bits, want) in [("u8", RnxTy::U8), ("u16", RnxTy::U16), ("u64", RnxTy::U64)] {
            let items = parse_rustdoc_json(&bitflags_doc(bits)).unwrap();
            let shape = items.iter().find(|item| item.name == "Perm").unwrap().shape.as_ref().unwrap();
            let TypeShape::BitFlags { bits: got, flags, .. } = shape else {
                panic!("{bits} did not lower to bitflags: {shape:?}");
            };
            assert_eq!(got, &want);
            assert_eq!(flags, &vec!["READ".to_string(), "WRITE".to_string()]);
        }
    }

    #[test]
    fn associated_consts_do_not_bleed_between_same_named_types() {
        let json = r##"{
          "index": {
            "0:1": {"id":"0:1","name":"Flags","inner":{"struct":{"kind":{"tuple":["0:2"]}}}},
            "0:2": {"id":"0:2","inner":{"struct_field":{"primitive":"u32"}}},
            "0:3": {"id":"0:3","inner":{"impl":{"trait":null,"for":{"resolved_path":{"path":"Flags","id":"0:1"}},"items":["0:4"]}}},
            "0:4": {"id":"0:4","name":"UNALIGNED","visibility":"public","inner":{"assoc_const":{}}},
            "0:5": {"id":"0:5","name":"Flags","inner":{"struct":{"kind":{"tuple":["0:6"]}}}},
            "0:6": {"id":"0:6","inner":{"struct_field":{"primitive":"u32"}}},
            "0:7": {"id":"0:7","inner":{"impl":{"trait":null,"for":{"resolved_path":{"path":"Flags","id":"0:5"}},"items":["0:8"]}}},
            "0:8": {"id":"0:8","name":"BILINEAR","visibility":"public","inner":{"assoc_const":{}}}
          }
        }"##;
        let parsed: Value = serde_json::from_str(json).unwrap();
        let index = parsed.get("index").and_then(Value::as_object).unwrap();
        assert_eq!(associated_const_names(index, "0:1", "Flags"), vec!["UNALIGNED".to_string()]);
        assert_eq!(associated_const_names(index, "0:5", "Flags"), vec!["BILINEAR".to_string()]);
    }

    #[test]
    fn bitflags_impls_without_target_id_match_by_name_only() {
        let json = bitflags_doc("u32").replace(r#""path": "Perm", "id": "0:2""#, r#""path": "Perm""#);
        let items = parse_rustdoc_json(&json).unwrap();
        let shape = items.iter().find(|item| item.name == "Perm").unwrap().shape.as_ref().unwrap();
        let TypeShape::BitFlags { flags, .. } = shape else {
            panic!("fallback impl did not lower to bitflags: {shape:?}");
        };
        assert_eq!(flags, &vec!["READ".to_string(), "WRITE".to_string()]);

        let json = r##"{
          "index": {
            "0:1": {"id":"0:1","name":"Flags","inner":{"struct":{"kind":{"tuple":["0:2"]}}}},
            "0:2": {"id":"0:2","inner":{"struct_field":{"primitive":"u32"}}},
            "0:3": {"id":"0:3","inner":{"impl":{"trait":null,"for":{"resolved_path":{"path":"Flags"}},"items":["0:4","0:5"]}}},
            "0:4": {"id":"0:4","name":"A","visibility":"public","inner":{"assoc_const":{}}},
            "0:5": {"id":"0:5","name":"SECRET","visibility":"crate","inner":{"assoc_const":{}}},
            "0:6impl": {"id":"0:6impl","inner":{"impl":{"trait":{"path":"Tr"},"for":{"resolved_path":{"path":"Flags","id":"0:1"}},"items":["0:6"]}}},
            "0:6": {"id":"0:6","name":"B","visibility":"public","inner":{"constant":{}}},
            "0:9": {"id":"0:9","name":"Other","inner":{"struct":{"kind":{"plain":{"fields":[]}}}}},
            "0:10": {"id":"0:10","inner":{"impl":{"trait":null,"for":{"resolved_path":{"path":"Other","id":"0:9"}},"items":["0:7"]}}},
            "0:7": {"id":"0:7","name":"UNRELATED","visibility":"public","inner":{"assoc_const":{}}}
          }
        }"##;
        let parsed: Value = serde_json::from_str(json).unwrap();
        let index = parsed.get("index").and_then(Value::as_object).unwrap();
        let impls = BitflagsIndex::build(index);
        assert_eq!(associated_const_names_indexed(index, &impls, "0:1", "Flags"), vec!["A".to_string(), "B".to_string()]);
        assert_eq!(associated_const_names_indexed(index, &impls, "0:9", "Other"), vec!["UNRELATED".to_string()]);
        assert_eq!(associated_const_names(index, "0:1", "Flags"), vec!["A".to_string(), "B".to_string()]);
    }

    #[test]
    fn constant_carrier_tuple_struct_is_not_bitflags() {
        let json = bitflags_doc("u8").replace(r#""items": ["0:5", "0:6", "0:7", "0:8"]"#, r#""items": ["0:5", "0:6"]"#);
        let items = parse_rustdoc_json(&json).unwrap();
        let shape = items.iter().find(|item| item.name == "Perm").unwrap().shape.as_ref().unwrap();
        assert!(matches!(shape, TypeShape::Struct { .. }), "{shape:?}");
    }

    #[test]
    fn tuple_struct_without_associated_consts_stays_a_struct() {
        let json = bitflags_doc("u8").replace(r#""items": ["0:5", "0:6", "0:7", "0:8"]"#, r#""items": []"#);
        let items = parse_rustdoc_json(&json).unwrap();
        let shape = items.iter().find(|item| item.name == "Perm").unwrap().shape.as_ref().unwrap();
        assert!(matches!(shape, TypeShape::Struct { .. }), "{shape:?}");
    }

    #[test]
    fn filters_public_items_and_renders_signatures() {
        let items = parse_rustdoc_json(JSON).unwrap();
        let names: Vec<&str> = items.iter().map(|i| i.name.as_str()).collect();
        assert!(names.contains(&"request_device"));
        assert!(names.contains(&"Device"));
        assert!(names.contains(&"send"));
        assert!(!names.contains(&"internal_secret"));
        assert!(!names.contains(&"private_fn"));
        let function = items.iter().find(|i| i.name == "request_device").unwrap();
        assert_eq!(function.signature.as_deref(), Some("fn request_device(adapter: u32, label: String) -> Device"));
        let method = items.iter().find(|i| i.name == "send").unwrap();
        assert_eq!(method.kind, RustItemKind::Method);
    }

    #[test]
    fn converts_inline_docs() {
        let items = parse_rustdoc_json(JSON).unwrap();
        let device = items.iter().find(|i| i.name == "Device").unwrap();
        assert_eq!(docs_to_rnx(&device.doc), "/**\n * A GPU device.\n */\n");
        assert_eq!(docs_to_rnx("ends with */ marker"), "/**\n * ends with * / marker\n */\n");
    }

    const GENERIC_JSON: &str = r##"{
      "root": "0:10",
      "index": {
        "0:10": {
          "id": "0:10", "name": "probe", "visibility": "public", "kind": {"module": null}, "attrs": [], "docs": "",
          "inner": {"module": {"items": ["0:1", "0:9"]}}
        },
        "0:1": {
          "id": "0:1", "name": "Counting", "visibility": "public",
          "kind": {"struct": null}, "attrs": [], "docs": "A counted value.",
          "inner": {"struct": {"generics": {"params": [
            {"name": "'a", "kind": {"lifetime": {"outlives": []}}},
            {"name": "T", "kind": {"type": {"bounds": [], "default": null}}}
          ]}, "kind": {"plain": {"fields": [], "has_stripped_fields": true}}}}
        },
        "0:2": {
          "id": "0:2", "name": null, "visibility": "default", "attrs": [],
          "inner": {"impl": {"trait": null, "is_synthetic": false,
            "generics": {"params": [
              {"name": "'b", "kind": {"lifetime": {"outlives": []}}},
              {"name": "T", "kind": {"type": {"bounds": [], "default": null}}}
            ]},
            "for": {"resolved_path": {"path": "Counting", "id": "0:1", "args": {"angle_bracketed": {"args": [
              {"lifetime": "'b"}, {"type": {"generic": "T"}}
            ]}}}},
            "items": ["0:3", "0:4", "0:7"]
          }}
        },
        "0:3": {
          "id": "0:3", "name": "new", "visibility": "public", "attrs": [], "docs": "Creates a value.",
          "inner": {"function": {"sig": {"inputs": [["value", {"generic": "T"}]], "output": {"generic": "Self"}}, "generics": {}, "header": {}}}
        },
        "0:4": {
          "id": "0:4", "name": "value", "visibility": "public", "attrs": [], "docs": "Reads the value.",
          "inner": {"function": {"sig": {"inputs": [["self", {"borrowed_ref": {"type": {"generic": "Self"}}}]], "output": {"generic": "T"}}, "generics": {}, "header": {}}}
        },
        "0:7": {
          "id": "0:7", "name": "convert", "visibility": "public", "attrs": [], "docs": "Converts a value.",
          "inner": {"function": {"sig": {"inputs": [["self", {"borrowed_ref": {"type": {"generic": "Self"}}}], ["value", {"generic": "U"}]], "output": {"generic": "U"}}, "generics": {"params": [{"name": "U", "kind": {"type": {"bounds": [], "default": null}}}]}, "header": {}}}
        },
        "0:5": {
          "id": "0:5", "name": null, "visibility": "default", "attrs": [],
          "inner": {"impl": {"trait": {"path": "Clone", "id": "0:9"}, "is_synthetic": false,
            "generics": {"params": []},
            "for": {"resolved_path": {"path": "Counting", "id": "0:1"}},
            "items": ["0:6"]
          }}
        },
        "0:6": {
          "id": "0:6", "name": "clone", "visibility": "public", "attrs": [],
          "inner": {"function": {"sig": {"inputs": [["self", {"generic": "Self"}]], "output": {"generic": "Self"}}, "generics": {}, "header": {}}}
        },
        "0:9": {
          "id": "0:9", "name": "Clone", "visibility": "public", "kind": {"trait": null}, "attrs": [], "docs": "",
          "inner": {"trait": {"items": []}}
        }
      }
    }"##;

    #[test]
    fn generic_inherent_impl_methods_are_extracted() {
        let items = parse_rustdoc_json(GENERIC_JSON).unwrap();
        let clone = items.iter().find(|item| item.name == "clone").unwrap();
        assert_eq!(clone.owner.as_deref(), Some("Counting"));
        assert_eq!(clone.impl_trait.as_deref(), Some("Clone"));
        let constructor = items.iter().find(|item| item.name == "new").unwrap();
        assert_eq!(constructor.owner.as_deref(), Some("Counting"));
        assert_eq!(constructor.type_params, vec!["T".to_string()]);
        assert_eq!(constructor.generic_lifetimes, 1);
        assert!(constructor.is_generic);
        let method = items.iter().find(|item| item.name == "value").unwrap();
        assert_eq!(method.type_params, vec!["T".to_string()]);
        assert_eq!(method.generic_lifetimes, 1);
        let convert = items.iter().find(|item| item.name == "convert").unwrap();
        assert_eq!(convert.type_params, vec!["T".to_string()]);
        assert_eq!(convert.fn_type_params, vec!["U".to_string()]);
        assert!(convert.is_generic);
        let shape = items.iter().find(|item| item.name == "Counting").unwrap();
        assert!(matches!(&shape.shape, Some(TypeShape::Struct { type_params, .. }) if type_params == &vec!["T".to_string()]));
    }

    #[test]
    fn naming_follows_language_rules() {
        assert_eq!(rnx_function_name("request_device"), "requestDevice");
        assert_eq!(rnx_function_name("render"), "render");
        assert_eq!(rnx_function_name("new"), "create");
        assert_eq!(rnx_ident("new"), "create");
        assert_eq!(rnx_ident("is"), "is_");
        assert_eq!(rnx_ident("default"), "default_");
        assert_eq!(rnx_ident("value"), "value");
        assert_eq!(rnx_type_name("texture_format"), "TextureFormat");
        assert_eq!(monomorph_suffix("requestDevice", &["i32"]), "requestDeviceI32");
        assert_eq!(specialization_type_name("i32").as_deref(), Some("Int32"));
        assert_eq!(specialization_type_name("i64").as_deref(), Some("Int64"));
        assert_eq!(specialization_type_name("u32").as_deref(), Some("UInt32"));
        assert_eq!(specialization_type_name("f64").as_deref(), Some("Float"));
        assert_eq!(specialization_type_name("Vec<u8>").as_deref(), Some("VecUInt8"));
        assert_eq!(specialization_type_name("std::io::BufReader<std::fs::File>").as_deref(), Some("BufReaderFile"));
        assert_eq!(canonical_specialization_name("Int"), "Int64");
        assert_eq!(canonical_specialization_name("Int64"), "Int64");
        assert_eq!(canonical_specialization_name("UInt"), "UInt64");
        assert_eq!(canonical_specialization_name("Float"), "Float");
        assert_eq!(dedupe_names(vec!["open".into(), "open".into(), "open".into()]), vec!["open", "open1", "open2"]);
    }

    #[test]
    fn impl_as_ref_str_lowers_to_a_string_parameter() {
        let value = serde_json::json!({
            "impl_trait": [{
                "trait_bound": {
                    "trait": {
                        "path": "AsRef",
                        "args": { "angle_bracketed": { "args": [{ "type": { "primitive": "str" } }] } }
                    }
                }
            }]
        });
        assert_eq!(parse_ty(&value), RnxTy::Str);
    }

    #[test]
    fn tuple_structs_with_stripped_fields_become_opaque_shapes() {
        let json = r##"{
          "format_version": 1,
          "index": {
            "0:1": {
              "id": "0:1", "name": "NodeId", "visibility": "public",
              "kind": {"struct": null}, "attrs": [], "docs": "",
              "inner": {"struct": {"kind": {"tuple": [null]}, "generics": {"params": []}}}
            }
          }
        }"##;
        let items = parse_rustdoc_json(json).unwrap();
        assert_eq!(items[0].shape, Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: Vec::new(),
            all_public: false,
        }));
    }

    #[test]
    fn private_struct_fields_are_not_kept_as_accessible_shape_fields() {
        let json = r##"{
          "format_version": 1,
          "root": "0:0",
          "index": {
            "0:1": {
              "id": "0:1", "name": "Size", "visibility": "public",
              "kind": {"struct": null}, "attrs": [], "docs": "",
              "inner": {"struct": {
                "generics": {"params": []},
                "kind": {"plain": {"fields": ["0:2", "0:3"], "has_stripped_fields": false}}
              }}
            },
            "0:2": {
              "id": "0:2", "name": "width", "visibility": "private",
              "kind": {"struct_field": null}, "attrs": [], "docs": "",
              "inner": {"struct_field": {"primitive": "f64"}}
            },
            "0:3": {
              "id": "0:3", "name": "height", "visibility": "default",
              "kind": {"struct_field": null}, "attrs": [], "docs": "",
              "inner": {"struct_field": {"primitive": "f64"}}
            }
          }
        }"##;
        let items = parse_rustdoc_json(json).unwrap();
        let size = items.iter().find(|item| item.name == "Size").unwrap();
        assert_eq!(size.shape, Some(TypeShape::Struct {
            type_params: Vec::new(),
            fields: Vec::new(),
            all_public: false,
        }));
    }

    #[test]
    fn external_type_ids_resolve_to_qualified_paths() {
        let json = r##"{
          "format_version": 1,
          "paths": {
            "1257": {"crate_id": 2, "path": ["core", "time", "Duration"], "kind": "struct"}
          },
          "external_crates": {
            "2": {"name": "core", "html_root_url": "https://doc.rust-lang.org/"}
          },
          "index": {
            "0:5": {
              "id": "0:5", "name": "wait", "visibility": "public",
              "kind": {"function": null}, "attrs": [], "docs": "",
              "inner": {"function": {"sig": {
                "inputs": [["timeout", {"resolved_path": {"path": "Duration", "id": 1257, "args": null}}]],
                "output": null
              }, "generics": {"params": []}}}
            }
          }
        }"##;
        let items = parse_rustdoc_json(json).unwrap();
        let sig = items[0].typed_signature.as_ref().unwrap();
        assert_eq!(sig.params, vec![("timeout".to_string(), RnxTy::Named {
            path: vec!["core".into(), "time".into(), "Duration".into()],
            args: Vec::new(),
        })]);
    }

    #[test]
    fn external_item_ids_keep_crate_and_full_definition_path() {
        let json = r##"{
          "format_version": 1,
          "paths": {
            "5056": {"crate_id": 2, "path": ["wgpu_types", "texture", "TextureDescriptor"], "kind": "struct"},
            "9": {"crate_id": 0, "path": ["wgpu", "Texture"], "kind": "struct"}
          },
          "external_crates": {
            "2": {"name": "wgpu_types", "html_root_url": ""}
          },
          "index": {}
        }"##;
        let ids = external_item_ids(json);
        assert_eq!(ids.len(), 1);
        assert_eq!(ids["5056"], ItemId {
            crate_name: "wgpu_types".to_string(),
            path: vec!["wgpu_types".into(), "texture".into(), "TextureDescriptor".into()],
            definition: vec!["wgpu_types".into(), "texture".into(), "TextureDescriptor".into()],
        });
    }

    #[test]
    fn external_items_carry_a_crate_prefix() {
        let mut item = enum_value_item("PrimitiveState", Vec::new());
        item.rust_def_path = vec!["render".to_string(), "PrimitiveState".to_string()];
        let mut items = vec![item];
        mark_external_items(&mut items, "wgpu_types");
        assert_eq!(item_external_crate(&items[0]), Some("wgpu_types"));
        assert_eq!(
            items[0].rust_def_path,
            vec!["$external".to_string(), "wgpu_types".to_string(), "render".to_string(), "PrimitiveState".to_string()]
        );
        assert!(item_external_crate(&enum_value_item("Local", Vec::new())).is_none());
    }

    #[test]
    fn foreign_handle_trait_impl_is_recognized_by_its_result_shape() {
        let index: serde_json::Map<String, serde_json::Value> = serde_json::from_str(r##"{
          "0:1": {"id": "0:1", "name": "Window", "visibility": "public",
                  "inner": {"struct": {"kind": {"plain": {"has_stripped_fields": true}}, "generics": {"params": []}}}},
          "0:2": {"id": "0:2", "name": "window_handle", "visibility": "default",
                  "inner": {"function": {"sig": {"output": {"resolved_path": {
                    "path": "Result", "name": "Result", "id": 0,
                    "args": {"angle_bracketed": {"args": [
                      {"type": {"resolved_path": {"path": "rwh_06::WindowHandle", "name": "WindowHandle", "id": 7,
                        "args": {"angle_bracketed": {"args": [{"lifetime": "'_"}]}}}}},
                      {"type": {"resolved_path": {"path": "rwh_06::HandleError", "name": "HandleError", "id": 8}}}
                    ]}}
                  }}}}}}
        }"##).unwrap();
        let imp: serde_json::Value = serde_json::from_str(r##"{
          "trait": {"path": "rwh_06::HasWindowHandle", "id": "0:3"},
          "for": {"resolved_path": {"path": "Window", "id": "0:1"}},
          "items": ["0:2"], "generics": {"params": []}
        }"##).unwrap();
        assert!(handle_shaped_trait_impl(&index, &imp, &opaque_struct_owners(&index)));
        let non_handle: serde_json::Value = serde_json::from_str(r##"{
          "trait": {"path": "rwh_06::HasWindowHandle", "id": "0:3"},
          "for": {"resolved_path": {"path": "Window", "id": "0:1"}},
          "items": [], "generics": {"params": []}
        }"##).unwrap();
        assert!(!handle_shaped_trait_impl(&index, &non_handle, &opaque_struct_owners(&index)));
    }

    #[test]
    fn referenced_external_enums_map_ids_to_crate_names() {
        let json = r##"{
          "paths": {
            "1": {"crate_id": 0, "path": ["probe"], "kind": "module"},
            "2": {"crate_id": 5, "path": ["wgpu_types", "texture", "TextureFormat"], "kind": "enum"},
            "3": {"crate_id": 5, "path": ["wgpu_types", "texture", "TextureViewDimension"], "kind": "enum"},
            "4": {"crate_id": 5, "path": ["wgpu_types", "texture", "TextureDescriptor"], "kind": "struct"},
            "5": {"crate_id": 5, "path": ["wgpu_types"], "kind": "module"}
          },
          "external_crates": {"5": {"name": "wgpu_types"}},
          "index": {
            "0:9": {
              "id": "0:9", "name": null, "visibility": "public",
              "inner": {"use": {"id": 5, "source": "wgpu_types", "is_glob": true}}
            },
            "0:1": {
              "id": "0:1", "name": "describe", "visibility": "public",
              "inner": {"function": {"sig": {
                "inputs": [["format", {"resolved_path": {"id": 2, "path": "TextureFormat"}}]],
                "output": {"resolved_path": {"id": 3, "path": "TextureViewDimension"}}
              }}}
            }
          }
        }"##;
        let map = referenced_external_values(json);
        let names = map.get("wgpu_types").expect("wgpu_types enums");
        assert!(names.contains_key("TextureFormat"));
        assert!(names.contains_key("TextureViewDimension"));
        assert!(!names.contains_key("TextureDescriptor"));
    }

    #[test]
    fn referenced_external_values_finds_handle_types_in_trait_impl_methods() {
        let json = r##"{
          "paths": {
            "2": {"crate_id": 5, "path": ["raw_window_handle", "WindowHandle"], "kind": "struct"},
            "3": {"crate_id": 5, "path": ["raw_window_handle", "HandleError"], "kind": "struct"}
          },
          "external_crates": {"5": {"name": "raw_window_handle"}},
          "index": {
            "0:9": {"id": "0:9", "name": null, "visibility": "public",
                    "inner": {"use": {"id": 2, "source": "rwh_06 as raw_window_handle", "is_glob": false}}},
            "0:1": {"id": "0:1", "name": "window_handle", "visibility": "default",
                    "inner": {"function": {"sig": {
                      "inputs": [],
                      "output": {"resolved_path": {"id": 2, "path": "WindowHandle",
                        "args": {"angle_bracketed": {"args": [{"lifetime": "'_"}]}}}}
                    }}}}
          }
        }"##;
        let map = referenced_external_values(json);
        assert!(map.get("raw_window_handle").map(|names| names.contains_key("WindowHandle")).unwrap_or(false), "{map:?}");
    }

    #[test]
    fn referenced_enums_skip_names_shadowed_by_non_enums() {
        let json = r##"{
          "paths": {
            "2": {"crate_id": 5, "path": ["log", "Level"], "kind": "enum"},
            "3": {"crate_id": 6, "path": ["vello", "Level"], "kind": "struct"}
          },
          "external_crates": {"5": {"name": "log"}, "6": {"name": "vello"}},
          "index": {
            "0:9": {"id": "0:9", "name": null, "visibility": "public", "inner": {"use": {"id": 2, "source": "log::Level", "is_glob": false}}},
            "0:10": {"id": "0:10", "name": null, "visibility": "public", "inner": {"use": {"id": 3, "source": "vello::Level", "is_glob": false}}},
            "0:1": {
              "id": "0:1", "name": "f", "visibility": "public",
              "inner": {"function": {"sig": {
                "inputs": [
                  ["a", {"resolved_path": {"id": 2, "path": "Level"}}],
                  ["b", {"resolved_path": {"id": 3, "path": "Level"}}]
                ],
                "output": null
              }}}
            }
          }
        }"##;
        let map = referenced_external_values(json);
        assert!(map.get("log").map(|names| names.is_empty()).unwrap_or(true));
    }

    #[test]
    fn referenced_external_values_finds_media_crate_types() {
        let json = r##"{
          "format_version": 61,
          "paths": {
            "2": {"crate_id": 5, "path": ["ffmpeg_next", "codec", "Codec"], "kind": "enum"},
            "3": {"crate_id": 6, "path": ["rodio", "Source"], "kind": "struct"}
          },
          "external_crates": {"5": {"name": "ffmpeg_next"}, "6": {"name": "rodio"}},
          "index": {
            "0:9": {"id": "0:9", "visibility": "public", "name": null,
                    "inner": {"use": {"id": 2, "source": "ffmpeg_next::codec::Codec", "is_glob": true}}},
            "0:10": {"id": "0:10", "visibility": "public", "name": null,
                    "inner": {"use": {"id": 3, "source": "rodio::Source", "is_glob": false}}},
            "0:1": {"id": "0:1", "visibility": "public", "name": "open",
                    "inner": {"function": {"sig": {
                      "inputs": [["codec", {"resolved_path": {"id": 2, "path": "Codec"}}]],
                      "output": {"resolved_path": {"id": 3, "path": "Source"}}
                    }}}}
          }
        }"##;
        let map = referenced_external_values(json);
        assert!(map.get("ffmpeg_next").is_some_and(|names| names.contains_key("Codec")));
        assert!(map.get("rodio").is_some_and(|names| names.contains_key("Source")));
    }

    #[test]
    fn iterator_trait_bound_reads_the_item_association() {
        let value = serde_json::json!({
            "impl_trait": [
                {"trait_bound": {"trait": {
                    "path": "ExactSizeIterator",
                    "args": {"angle_bracketed": {"args": [], "constraints": [
                        {"name": "Item", "binding": {"equality": {"type": {
                            "resolved_path": {"path": "parley::layout::Line", "args": {
                                "angle_bracketed": {"args": [
                                    {"lifetime": "'_"},
                                    {"type": {"generic": "B"}}
                                ]}
                            }}
                        }}}}
                    ]}}}
                }},
                {"outlives": "'_"},
                {"trait_bound": {"trait": {"path": "Clone", "args": null}}}
            ]
        });
        assert_eq!(
            parse_ty(&value),
            RnxTy::Iterator(Box::new(RnxTy::Named {
                path: vec!["parley".into(), "layout".into(), "Line".into()],
                args: vec![named("B")],
            }))
        );
    }

    #[test]
    fn synthetic_range_and_grapheme_items_are_available() {
        assert_eq!(range_value_item().name, "Range");
        let names: Vec<String> = grapheme_value_items().into_iter().map(|item| item.name).collect();
        assert_eq!(names, vec!["grapheme_next", "grapheme_prev"]);
    }

    #[test]
    fn range_bounds_usize_binds_to_a_concrete_range() {
        let value = serde_json::json!({
            "impl_trait": [{
                "trait_bound": {
                    "trait": {
                        "path": "RangeBounds",
                        "args": { "angle_bracketed": { "args": [{ "type": { "primitive": "usize" } }] } }
                    }
                }
            }]
        });
        assert_eq!(parse_ty(&value), RnxTy::impl_trait(
            TraitSetKind::Impl,
            vec![TraitBound { path: vec!["RangeBounds".to_string()], args: vec![RnxTy::Usize] }],
            Vec::new(),
            None,
            Box::new(RnxTy::Named {
                path: vec!["std".into(), "ops".into(), "Range".into()],
                args: vec![RnxTy::Usize],
            }),
        ));
        let unbound = serde_json::json!({
            "impl_trait": [{
                "trait_bound": {
                    "trait": {
                        "path": "RangeBounds",
                        "args": { "angle_bracketed": { "args": [] } }
                    }
                }
            }]
        });
        assert!(matches!(parse_ty(&unbound), RnxTy::Unsupported(_)));
    }

    fn parenthesized(path: &str, inputs: serde_json::Value, output: serde_json::Value) -> serde_json::Value {
        serde_json::json!({
            "trait_bound": {
                "trait": {
                    "path": path,
                    "args": { "parenthesized": { "inputs": inputs, "output": output } }
                }
            }
        })
    }

    #[test]
    fn callback_params_with_static_outlives_are_detected() {
        let callable = |output: serde_json::Value| parenthesized(
            "FnOnce", serde_json::json!([{ "primitive": "i32" }]), output,
        );
        let function = |inputs: serde_json::Value, generics: serde_json::Value| serde_json::json!({
            "inner": { "function": {
                "sig": { "inputs": inputs },
                "generics": generics,
            } }
        });

        let deferred = function(
            serde_json::json!([["cb", { "impl_trait": [callable(serde_json::Value::Null), { "outlives": "'static" }] }]]),
            serde_json::Value::Null,
        );
        assert_eq!(static_callback_params(&deferred), BTreeSet::from(["cb".to_string()]));

        let scoped = function(
            serde_json::json!([["cb", { "impl_trait": [callable(serde_json::Value::Null)] }]]),
            serde_json::Value::Null,
        );
        assert!(static_callback_params(&scoped).is_empty());

        let deferred_generic = function(
            serde_json::json!([["callback", { "generic": "F" }]]),
            serde_json::json!({
                "params": [],
                "where_predicates": [{
                    "bound_predicate": {
                        "type": { "generic": "F" },
                        "bounds": [callable(serde_json::Value::Null), { "outlives": "'static" }],
                    }
                }]
            }),
        );
        assert_eq!(static_callback_params(&deferred_generic), BTreeSet::from(["callback".to_string()]));
    }

    #[test]
    fn rustdoc_callable_forms_use_parenthesized_trait_args() {
        let cb = parse_ty(&serde_json::json!({
            "impl_trait": [parenthesized("Fn", serde_json::json!([{ "primitive": "i32" }]), serde_json::json!({ "primitive": "i32" }))]
        }));
        assert_eq!(cb, RnxTy::Callback {
            kind: CallbackKind::Fn,
            inputs: vec![RnxTy::I32],
            output: Some(Box::new(RnxTy::I32)),
        });

        let unit = parse_ty(&serde_json::json!({
            "impl_trait": [parenthesized("core::ops::FnMut", serde_json::json!([{ "primitive": "i32" }]), serde_json::Value::Null)]
        }));
        assert_eq!(unit, RnxTy::Callback {
            kind: CallbackKind::FnMut,
            inputs: vec![RnxTy::I32],
            output: None,
        });

        let once = parse_ty(&serde_json::json!({
            "impl_trait": [parenthesized("FnOnce", serde_json::json!([{ "primitive": "i32" }]), serde_json::Value::Null)]
        }));
        assert_eq!(once, RnxTy::Callback {
            kind: CallbackKind::FnOnce,
            inputs: vec![RnxTy::I32],
            output: None,
        });

        let pointer = parse_ty(&serde_json::json!({
            "function_pointer": {
                "sig": {
                    "inputs": [["_", { "primitive": "i32" }]],
                    "output": { "primitive": "i32" },
                    "is_c_variadic": false
                },
                "generic_params": [],
                "header": { "abi": { "C": { "unwind": false } }, "is_const": false, "is_unsafe": false, "is_async": false }
            }
        }));
        assert_eq!(pointer, RnxTy::Callback {
            kind: CallbackKind::ExternC,
            inputs: vec![RnxTy::I32],
            output: Some(Box::new(RnxTy::I32)),
        });

        let rust_pointer = parse_ty(&serde_json::json!({
            "function_pointer": {
                "sig": { "inputs": [], "output": null, "is_c_variadic": false },
                "generic_params": [],
                "header": { "abi": "Rust", "is_const": false, "is_unsafe": false, "is_async": false }
            }
        }));
        assert!(matches!(&rust_pointer, RnxTy::Unsupported(reason) if reason.contains("Rust ABI function pointer")), "{rust_pointer:?}");

        let mixed = parse_ty(&serde_json::json!({
            "impl_trait": [
                parenthesized("Fn", serde_json::json!([]), serde_json::Value::Null),
                { "trait_bound": { "trait": { "path": "Send" } } }
            ]
        }));
        assert!(matches!(mixed, RnxTy::Callback { kind: CallbackKind::Fn, .. }), "{mixed:?}");
    }

    fn boxed_dyn(path: &str, trait_name: &str, inputs: serde_json::Value, output: serde_json::Value, extra: serde_json::Value) -> serde_json::Value {
        let mut bounds = vec![parenthesized(trait_name, inputs, output)];
        if !extra.is_null() {
            bounds.push(extra);
        }
        serde_json::json!({
            "resolved_path": {
                "path": path,
                "args": { "angle_bracketed": { "args": [
                    { "type": { "dyn_trait": bounds } }
                ] } }
            }
        })
    }

    #[test]
    fn boxed_callable_trait_objects_lower_to_callbacks() {
        let value = boxed_dyn(
            "alloc::boxed::Box", "Fn", serde_json::json!([{ "primitive": "i32" }]),
            serde_json::json!({ "primitive": "i32" }), serde_json::Value::Null,
        );
        assert_eq!(parse_ty(&value), RnxTy::Callback {
            kind: CallbackKind::Fn,
            inputs: vec![RnxTy::I32],
            output: Some(Box::new(RnxTy::I32)),
        });

        let value = boxed_dyn(
            "std::boxed::Box", "FnMut", serde_json::json!([{ "primitive": "u32" }]),
            serde_json::Value::Null,
            serde_json::json!({ "trait_bound": { "trait": { "path": "Send" } } }),
        );
        assert_eq!(parse_ty(&value), RnxTy::Callback {
            kind: CallbackKind::FnMut,
            inputs: vec![RnxTy::U32],
            output: None,
        });

        let value = boxed_dyn(
            "Box", "FnOnce", serde_json::json!([]), serde_json::Value::Null, serde_json::Value::Null,
        );
        assert_eq!(parse_ty(&value), RnxTy::Callback {
            kind: CallbackKind::FnOnce,
            inputs: Vec::new(),
            output: None,
        });
    }

    fn boxed_dyn_from_traits(traits: serde_json::Value, lifetime: &str) -> serde_json::Value {
        serde_json::json!({
            "resolved_path": {
                "path": "Box",
                "args": { "angle_bracketed": { "args": [
                    { "type": { "dyn_trait": { "traits": traits, "lifetime": lifetime } } }
                ] } }
            }
        })
    }

    #[test]
    fn dyn_fn_with_lifetime_and_unshaped_input_keeps_its_callback_signature() {
        let value = boxed_dyn_from_traits(serde_json::json!([
            { "trait": { "path": "Fn", "args": { "parenthesized": {
                "inputs": [{ "borrowed_ref": {
                    "is_mutable": false,
                    "type": { "resolved_path": { "path": "XErrorEvent" } }
                }}],
                "output": null
            } } }, "generic_params": [] }
        ]), "'static");
        assert_eq!(parse_ty(&value), RnxTy::Callback {
            kind: CallbackKind::Fn,
            inputs: vec![RnxTy::Ref { mutable: false, inner: Box::new(named("XErrorEvent")) }],
            output: None,
        });
    }

    #[test]
    fn dyn_fn_with_lifetime_bound_still_parses() {
        let value = boxed_dyn_from_traits(serde_json::json!([
            { "trait": { "path": "Fn", "args": { "parenthesized": {
                "inputs": [{ "primitive": "i32" }], "output": null
            } } }, "generic_params": [] }
        ]), "'a");
        assert_eq!(parse_ty(&value), RnxTy::Callback {
            kind: CallbackKind::Fn,
            inputs: vec![RnxTy::I32],
            output: None,
        });

        let value = boxed_dyn(
            "Box", "Fn", serde_json::json!([{ "primitive": "i32" }]),
            serde_json::Value::Null, serde_json::json!({ "outlives": "'static" }),
        );
        assert_eq!(parse_ty(&value), RnxTy::Callback {
            kind: CallbackKind::Fn,
            inputs: vec![RnxTy::I32],
            output: None,
        });
    }

    #[test]
    fn unsupported_callable_input_with_a_path_becomes_an_opaque_handle() {
        let value = boxed_dyn_from_traits(serde_json::json!([
            { "trait": { "path": "Fn", "args": { "parenthesized": {
                "inputs": [{ "dyn_trait": {
                    "traits": [{ "trait": { "path": "XErrorEvent" }, "generic_params": [] }],
                    "lifetime": null
                } }],
                "output": null
            } } }, "generic_params": [] }
        ]), "'static");
        assert_eq!(parse_ty(&value), RnxTy::Callback {
            kind: CallbackKind::Fn,
            inputs: vec![named("XErrorEvent")],
            output: None,
        });
    }

    #[test]
    fn callable_input_without_a_usable_path_still_rejects() {
        let value = boxed_dyn(
            "Box", "Fn", serde_json::json!([{ "unrecognized": true }]),
            serde_json::Value::Null, serde_json::Value::Null,
        );
        let ty = parse_ty(&value);
        assert!(matches!(&ty, RnxTy::Unsupported(reason) if reason.contains("trait object dyn Fn")), "{ty:?}");
    }


    #[test]
    fn dyn_principal_with_autos_and_lifetime_object_form() {
        let value = serde_json::json!({
            "dyn_trait": {
                "traits": [
                    { "trait_bound": { "trait": { "path": "std::error::Error" } } },
                    { "trait_bound": { "trait": { "path": "Send" } } },
                    { "trait_bound": { "trait": { "path": "Sync" } } },
                ],
                "lifetime": "'static",
            }
        });
        assert_eq!(parse_ty(&value), RnxTy::impl_trait(
            TraitSetKind::Dyn,
            vec![TraitBound { path: vec!["std".to_string(), "error".to_string(), "Error".to_string()], args: Vec::new() }],
            vec!["Send".to_string(), "Sync".to_string()],
            Some("'static".to_string()),
            Box::new(named("Error")),
        ));
    }

    #[test]
    fn dyn_two_non_auto_traits_parse_as_a_set() {
        let value = serde_json::json!({
            "dyn_trait": [
                { "trait_bound": { "trait": { "path": "Alpha" } } },
                { "trait_bound": { "trait": { "path": "Beta" } } },
            ]
        });
        let ty = parse_ty(&value);
        let names = ty.trait_set_names();
        assert_eq!(names, vec!["Alpha".to_string(), "Beta".to_string()], "{ty:?}");
    }

    #[test]
    fn impl_multi_generic_bounds_become_a_trait_set() {
        let value = serde_json::json!({
            "impl_trait": [
                { "trait_bound": { "trait": { "path": "Logger" } } },
                { "trait_bound": { "trait": { "path": "Handler" } } },
            ]
        });
        let ty = parse_ty(&value);
        assert_eq!(ty.trait_set_names(), vec!["Handler".to_string(), "Logger".to_string()], "{ty:?}");
        assert!(matches!(&ty, RnxTy::ImplTrait { kind: TraitSetKind::Impl, .. }), "{ty:?}");
    }

    #[test]
    fn impl_as_ref_str_with_another_bound_is_unsupported() {
        let value = serde_json::json!({
            "impl_trait": [
                { "trait_bound": { "trait": { "path": "AsRef", "args": { "angle_bracketed": { "args": [{ "type": { "primitive": "str" } }] } } } } },
                { "trait_bound": { "trait": { "path": "Handler" } } },
            ]
        });
        let ty = parse_ty(&value);
        assert!(matches!(&ty, RnxTy::Unsupported(reason) if reason.contains("AsRef") && reason.contains("Handler")), "{ty:?}");
    }

    #[test]
    fn non_callable_trait_objects_stay_unsupported_with_a_reason() {
        let value = serde_json::json!({
            "dyn_trait": [{ "trait_bound": { "trait": { "path": "std::error::Error" } } }]
        });
        let ty = parse_ty(&value);
        assert_eq!(ty, RnxTy::impl_trait(
            TraitSetKind::Dyn,
            vec![TraitBound { path: vec!["std".to_string(), "error".to_string(), "Error".to_string()], args: Vec::new() }],
            Vec::new(),
            None,
            Box::new(named("Error")),
        ));

        let value = boxed_dyn(
            "alloc::boxed::Box", "Fn", serde_json::json!([{ "primitive": "i32" }]),
            serde_json::Value::Null,
            serde_json::json!({ "trait_bound": { "trait": { "path": "Clone" } } }),
        );
        let ty = parse_ty(&value);
        assert!(matches!(&ty, RnxTy::Unsupported(reason) if reason.contains("trait object")), "{ty:?}");

        let value = serde_json::json!({
            "dyn_trait": [parenthesized("Fn", serde_json::json!([]), serde_json::Value::Null)]
        });
        assert_eq!(parse_ty(&value), RnxTy::Callback {
            kind: CallbackKind::Fn,
            inputs: Vec::new(),
            output: None,
        });
    }

    #[test]
    fn boxed_single_trait_object_becomes_boxed_impl_trait() {
        let value = serde_json::json!({
            "resolved_path": {
                "path": "alloc::boxed::Box",
                "args": { "angle_bracketed": { "args": [
                    { "type": { "dyn_trait": [{ "trait_bound": { "trait": { "path": "std::error::Error" } } }] } }
                ] } }
            }
        });
        assert_eq!(parse_ty(&value), RnxTy::Named {
            path: vec!["Box".to_string()],
            args: vec![RnxTy::impl_trait(
                TraitSetKind::Dyn,
                vec![TraitBound { path: vec!["std".to_string(), "error".to_string(), "Error".to_string()], args: Vec::new() }],
                Vec::new(),
                None,
                Box::new(named("Error")),
            )],
        });
    }

    #[test]
    fn generic_fn_bound_is_recorded_as_a_callback_type() {
        let generics = serde_json::json!({
            "params": [{
                "name": "F",
                "kind": { "type": {
                    "bounds": [parenthesized("FnMut", serde_json::json!([{ "primitive": "i32" }]), serde_json::json!({ "primitive": "i32" }))],
                    "default": null,
                    "is_synthetic": false
                } }
            }],
            "where_predicates": []
        });
        let bounds = callback_bounds(Some(&generics));
        assert_eq!(bounds.get("F"), Some(&RnxTy::Callback {
            kind: CallbackKind::FnMut,
            inputs: vec![RnxTy::I32],
            output: Some(Box::new(RnxTy::I32)),
        }));
    }

    #[test]
    fn style_property_carries_weight_family_and_decorations() {
        let property = style_value_items().into_iter().find(|item| item.name == "StyleProperty").unwrap();
        let Some(TypeShape::Enum { variants, .. }) = &property.shape else { panic!("StyleProperty must be an enum") };
        for name in ["FontWeight", "FontFamily", "Underline", "Strikethrough"] {
            assert!(variants.iter().any(|(variant, _)| variant == name), "missing {name}");
        }
        let exclusions = style_value_exclusions();
        assert!(!exclusions.iter().any(|(name, _)| name.ends_with("::FontWeight")));
        assert!(!exclusions.iter().any(|(name, _)| name.ends_with("::FontFamily")));
        assert!(!exclusions.iter().any(|(name, _)| name.ends_with("::Underline")));
        assert!(!exclusions.iter().any(|(name, _)| name.ends_with("::Strikethrough")));
    }
    const TRAIT_JSON: &str = r##"{
      "root": "0:1",
      "index": {
        "0:1": {
          "id": "0:1", "name": "probe", "visibility": "public",
          "kind": {"module": null}, "attrs": [], "docs": "",
          "inner": {"module": {"items": ["0:2", "0:5"]}}
        },
        "0:2": {
          "id": "0:2", "name": "Handler", "visibility": "public",
          "kind": {"trait": null}, "attrs": [], "docs": "A handler.",
          "inner": {"trait": {
            "items": ["0:3", "0:4"],
            "generics": {"params": [], "where_predicates": []},
            "bounds": []
          }}
        },
        "0:3": {
          "id": "0:3", "name": "on_start", "visibility": "default",
          "kind": {"function": null}, "attrs": [], "docs": "Start.",
          "inner": {"function": {
            "sig": {"inputs": [["self", {"borrowed_ref": {"lifetime": null, "is_mutable": true, "type": {"generic": "Self"}}}], ["count", {"primitive": "i32"}]], "output": null, "is_c_variadic": false},
            "generics": {"params": [], "where_predicates": []},
            "header": {"is_unsafe": false, "is_async": false}
          }}
        },
        "0:4": {
          "id": "0:4", "name": "on_tick", "visibility": "default",
          "kind": {"function": null}, "attrs": [], "docs": "Tick.",
          "inner": {"function": {
            "sig": {"inputs": [["self", {"borrowed_ref": {"lifetime": null, "is_mutable": true, "type": {"generic": "Self"}}}], ["count", {"primitive": "i32"}]], "output": {"primitive": "i32"}, "is_c_variadic": false},
            "generics": {"params": [], "where_predicates": []},
            "header": {"is_unsafe": false, "is_async": false}
          }}
        },
        "0:5": {
          "id": "0:5", "name": "drive", "visibility": "public",
          "kind": {"function": null}, "attrs": [], "docs": "Drive.",
          "inner": {"function": {
            "sig": {"inputs": [["handler", {"borrowed_ref": {"lifetime": null, "is_mutable": true, "type": {"generic": "H"}}}], ["times", {"primitive": "i32"}]], "output": {"primitive": "i32"}, "is_c_variadic": false},
            "generics": {"params": [{"name": "H", "kind": {"type": {"bounds": [{"trait_bound": {"trait": {"path": "Handler", "id": "0:2", "args": null}}}]}}}]},
            "header": {}
          }}
        }
      }
    }"##;

    #[test]
    fn trait_definitions_and_bounds_come_from_rustdoc_json() {
        let traits = parse_trait_defs(TRAIT_JSON).unwrap();
        assert_eq!(traits.len(), 1);
        let handler = &traits[0];
        assert_eq!(handler.name, "Handler");
        assert_eq!(handler.rust_path, "crate::Handler");
        assert_eq!(handler.methods.len(), 2);
        assert_eq!(handler.methods[0].name, "on_start");
        assert!(handler.methods[1].sig.result.is_some());
        let items = parse_rustdoc_json(TRAIT_JSON).unwrap();
        let drive = items.iter().find(|item| item.name == "drive").unwrap();
        assert_eq!(drive.trait_bounds.get("H"), Some(&vec!["Handler".to_string()]));
        assert!(drive.callback_params.is_empty());
    }

    #[test]
    fn trait_impl_associated_type_substitutes_self_item() {
        let json = serde_json::json!({
            "format_version": 60,
            "root": "0",
            "index": {
                "0": {
                    "id": "0", "crate_id": 0, "name": "", "kind": "module", "visibility": "public",
                    "inner": { "module": { "is_crate": true, "items": ["1", "2", "3"] } }
                },
                "1": {
                    "id": "1", "crate_id": 0, "name": "Decoder", "kind": "struct", "visibility": "public",
                    "inner": { "struct": { "kind": { "plain": { "fields": [], "has_stripped_fields": true } }, "generics": { "params": [], "where_predicates": [] }, "impls": ["3"] } }
                },
                "2": {
                    "id": "2", "crate_id": 0, "name": "Iterator", "kind": "trait", "visibility": "public",
                    "inner": { "trait": { "generics": { "params": [], "where_predicates": [] }, "bounds": [], "items": [] } }
                },
                "3": {
                    "id": "3", "crate_id": 0, "kind": "impl", "visibility": "public",
                    "inner": { "impl": {
                        "trait": { "path": "Iterator", "id": "2", "args": null },
                        "for": { "resolved_path": { "path": "Decoder", "id": "1", "args": null } },
                        "generics": { "params": [
                            { "name": "Item", "kind": { "type": { "binding": { "equality": { "type": { "primitive": "f32" } } }, "bounds": [], "default": null } } }
                        ], "where_predicates": [] },
                        "items": ["4"], "is_synthetic": false
                    } }
                },
                "4": {
                    "id": "4", "crate_id": 0, "name": "next", "kind": "function", "visibility": "public",
                    "inner": { "function": {
                        "header": {}, "generics": { "params": [], "where_predicates": [] },
                        "sig": { "inputs": [["self", {"borrowed_ref": {"type": {"generic": "Self"}, "is_mutable": true}}]], "output": {
                            "resolved_path": { "path": "Option", "args": { "angle_bracketed": { "args": [
                                { "type": { "qualified_path": { "name": "Item", "self_type": { "generic": "Self" }, "trait": { "path": "Iterator", "id": "2" } } } }
                            ], "constraints": [] } } }
                        }, "is_c_variadic": false }
                    } }
                }
            },
            "external_crates": {}, "paths": {}
        });
        let items = parse_rustdoc_json(&json.to_string()).unwrap();
        let next = items.iter().find(|item| item.name == "next").unwrap();
        assert_eq!(next.impl_trait.as_deref(), Some("Iterator"));
        assert_eq!(next.typed_signature.as_ref().and_then(|sig| sig.result.clone()), Some(RnxTy::Option(Box::new(RnxTy::F32))));
    }

    #[test]
    fn into_iterator_impl_associated_type_substitutes_self_into_iter() {
        let json = serde_json::json!({
            "format_version": 60,
            "root": "0",
            "index": {
                "0": {
                    "id": "0", "crate_id": 0, "name": "", "kind": "module", "visibility": "public",
                    "inner": { "module": { "is_crate": true, "items": ["1", "2", "3"] } }
                },
                "1": {
                    "id": "1", "crate_id": 0, "name": "Decoder", "kind": "struct", "visibility": "public",
                    "inner": { "struct": { "kind": { "plain": { "fields": [], "has_stripped_fields": true } }, "generics": { "params": [], "where_predicates": [] }, "impls": ["3"] } }
                },
                "2": {
                    "id": "2", "crate_id": 0, "name": "IntoIterator", "kind": "trait", "visibility": "public",
                    "inner": { "trait": { "generics": { "params": [], "where_predicates": [] }, "bounds": [], "items": [] } }
                },
                "3": {
                    "id": "3", "crate_id": 0, "kind": "impl", "visibility": "public",
                    "inner": { "impl": {
                        "trait": { "path": "IntoIterator", "id": "2", "args": null },
                        "for": { "resolved_path": { "path": "Decoder", "id": "1", "args": null } },
                        "generics": { "params": [
                            { "name": "IntoIter", "kind": { "type": { "binding": { "equality": { "type": { "primitive": "f32" } } }, "bounds": [], "default": null } } }
                        ], "where_predicates": [] },
                        "items": ["4"], "is_synthetic": false
                    } }
                },
                "4": {
                    "id": "4", "crate_id": 0, "name": "into_iter", "kind": "function", "visibility": "public",
                    "inner": { "function": {
                        "header": {}, "generics": { "params": [], "where_predicates": [] },
                        "sig": { "inputs": [["self", {"borrowed_ref": {"type": {"generic": "Self"}, "is_mutable": false}}]], "output": {
                            "qualified_path": { "name": "IntoIter", "self_type": { "generic": "Self" }, "trait": { "path": "IntoIterator", "id": "2" } }
                        }, "is_c_variadic": false }
                    } }
                }
            },
            "external_crates": {}, "paths": {}
        });
        let items = parse_rustdoc_json(&json.to_string()).unwrap();
        let into_iter = items.iter().find(|item| item.name == "into_iter").expect("into_iter method extracted");
        assert_eq!(into_iter.impl_trait.as_deref(), Some("IntoIterator"));
        assert_eq!(into_iter.typed_signature.as_ref().and_then(|sig| sig.result.clone()), Some(RnxTy::F32));
    }

    #[test]
    fn into_iterator_constraint_extracted_from_where_predicates() {
        let generics = serde_json::json!({
            "params": [],
            "where_predicates": [{
                "bound_predicate": {
                    "type": { "generic": "I" },
                    "bounds": [{
                        "trait_bound": {
                            "trait": {
                                "path": "IntoIterator",
                                "args": { "angle_bracketed": { "args": [], "constraints": [{
                                    "name": "Item",
                                    "binding": { "equality": { "type": { "primitive": "i32" } } }
                                }] } }
                            },
                            "generic_params": []
                        }
                    }]
                }
            }]
        });
        let args = foreign_trait_bound_args(Some(&generics));
        assert_eq!(args.get(&("I".to_string(), "IntoIterator".to_string())), Some(&vec![RnxTy::I32]));
    }

    #[test]
    fn multi_bound_params_keep_per_trait_args() {
        let generics = serde_json::json!({
            "params": [{
                "name": "P",
                "kind": { "type": {
                    "bounds": [
                        { "trait_bound": { "trait": { "path": "Clone", "args": null }, "generic_params": [] } },
                        { "trait_bound": { "trait": { "path": "Into", "args": { "angle_bracketed": { "args": [{ "type": { "resolved_path": { "path": "Position", "args": null } } }], "constraints": [] } } }, "generic_params": [] } }
                    ],
                    "default": null
                } }
            }],
            "where_predicates": []
        });
        let args = foreign_trait_bound_args(Some(&generics));
        assert_eq!(args.len(), 1);
        assert!(args.contains_key(&("P".to_string(), "Into".to_string())));
    }

    #[test]
    fn concrete_owner_arg_impl_is_reported_as_dropped() {
        let json = serde_json::json!({
            "format_version": 60,
            "root": "0",
            "index": {
                "0": {
                    "id": "0", "crate_id": 0, "name": "", "kind": "module", "visibility": "public",
                    "inner": { "module": { "is_crate": true, "items": ["1", "2"] } }
                },
                "1": {
                    "id": "1", "crate_id": 0, "name": "Window", "kind": "struct", "visibility": "public",
                    "inner": { "struct": { "kind": { "plain": { "fields": [], "has_stripped_fields": true } }, "generics": { "params": [], "where_predicates": [] }, "impls": ["2"] } }
                },
                "2": {
                    "id": "2", "crate_id": 0, "kind": "impl", "visibility": "public",
                    "inner": { "impl": {
                        "trait": null,
                        "for": { "resolved_path": { "path": "Window", "id": "1", "args": { "angle_bracketed": { "args": [{ "type": { "primitive": "f64" } }], "constraints": [] } } } },
                        "generics": { "params": [], "where_predicates": [] },
                        "items": [], "is_synthetic": false
                    } }
                }
            },
            "external_crates": {}, "paths": {}
        });
        let (_, dropped) = parse_rustdoc_json_with_dropped(&json.to_string()).unwrap();
        assert!(
            dropped.iter().any(|record| record.name == "Window" && record.reason.contains("concrete owner type argument")),
            "{dropped:?}"
        );
    }

    #[test]
    fn concrete_projection_resolves_through_the_impl_binding() {
        let json = serde_json::json!({
            "format_version": 60,
            "root": "0",
            "index": {
                "0": {
                    "id": "0", "crate_id": 0, "name": "", "kind": "module", "visibility": "public",
                    "inner": { "module": { "is_crate": true, "items": ["1", "2", "3", "4"] } }
                },
                "1": {
                    "id": "1", "crate_id": 0, "name": "Decoder", "kind": "struct", "visibility": "public",
                    "inner": { "struct": { "kind": { "plain": { "fields": [], "has_stripped_fields": true } }, "generics": { "params": [], "where_predicates": [] }, "impls": ["3"] } }
                },
                "2": {
                    "id": "2", "crate_id": 0, "name": "Iterator", "kind": "trait", "visibility": "public",
                    "inner": { "trait": { "generics": { "params": [], "where_predicates": [] }, "bounds": [], "items": [] } }
                },
                "3": {
                    "id": "3", "crate_id": 0, "kind": "impl", "visibility": "public",
                    "inner": { "impl": {
                        "trait": { "path": "Iterator", "id": "2", "args": null },
                        "for": { "resolved_path": { "path": "Decoder", "id": "1", "args": null } },
                        "generics": { "params": [
                            { "name": "Item", "kind": { "type": { "binding": { "equality": { "type": { "primitive": "f32" } } }, "bounds": [], "default": null } } }
                        ], "where_predicates": [] },
                        "items": [], "is_synthetic": false
                    } }
                },
                "4": {
                    "id": "4", "crate_id": 0, "name": "first_item", "kind": "function", "visibility": "public",
                    "inner": { "function": {
                        "header": {}, "generics": { "params": [], "where_predicates": [] },
                        "sig": { "inputs": [], "output": {
                            "qualified_path": { "name": "Item", "self_type": { "resolved_path": { "path": "Decoder", "id": "1", "args": null } }, "trait": { "path": "Iterator", "id": "2" } }
                        }, "is_c_variadic": false }
                    } }
                }
            },
            "external_crates": {}, "paths": {}
        });
        let items = parse_rustdoc_json(&json.to_string()).unwrap();
        let first = items.iter().find(|item| item.name == "first_item").unwrap();
        assert_eq!(first.typed_signature.as_ref().and_then(|sig| sig.result.clone()), Some(RnxTy::F32));
    }

    #[test]
    fn qualified_paths_preserve_the_projection() {
        let value = serde_json::json!({
            "qualified_path": {
                "name": "Item",
                "self_type": { "resolved_path": { "path": "Vec", "args": { "angle_bracketed": { "args": [{ "type": { "primitive": "i32" } }], "constraints": [] } } } },
                "trait": { "path": "IntoIterator", "args": null },
                "args": null
            }
        });
        let ty = parse_ty(&value);
        assert_eq!(
            ty,
            RnxTy::Assoc {
                self_ty: Box::new(RnxTy::Vec(Box::new(RnxTy::I32))),
                trait_path: vec!["IntoIterator".to_string()],
                trait_args: Vec::new(),
                name: "Item".to_string(),
                args: Vec::new(),
            }
        );
        assert_eq!(ty.ty_text(), "<Vec<I32> as IntoIterator>::Item");
    }

    #[test]
    fn trait_defaults_and_call_site_bindings_come_from_rustdoc_json() {
        let json = serde_json::json!({
            "format_version": 60,
            "root": "0",
            "index": {
                "0": {
                    "id": "0", "crate_id": 0, "name": "", "kind": "module",
                    "inner": { "module": { "is_crate": true, "items": ["1", "3"] } }
                },
                "1": {
                    "id": "1", "crate_id": 0, "name": "Handler", "kind": "trait", "visibility": "public",
                    "inner": { "trait": {
                        "generics": { "params": [
                            { "name": "T", "kind": { "type": {
                                "bounds": [], "default": { "tuple": [] }, "is_synthetic": false
                            } } }
                        ], "where_predicates": [] },
                        "bounds": [],
                        "items": ["2"]
                    } }
                },
                "2": {
                    "id": "2", "crate_id": 0, "name": "on_start", "kind": "function", "visibility": "public",
                    "inner": { "function": {
                        "header": {}, "generics": { "params": [], "where_predicates": [] },
                        "sig": { "inputs": [
                            ["self", { "generic": "Self" }],
                            ["value", { "generic": "T" }]
                        ], "output": null }
                    } }
                },
                "3": {
                    "id": "3", "crate_id": 0, "name": "drive", "kind": "function", "visibility": "public",
                    "inner": { "function": {
                        "header": {},
                        "generics": { "params": [
                            { "name": "H", "kind": { "type": {
                                "bounds": [{ "trait_bound": { "trait": {
                                    "path": "Handler", "id": "1",
                                    "args": { "angle_bracketed": {
                                        "args": [{ "type": { "primitive": "i32" } }],
                                        "constraints": []
                                    } }
                                }, "generic_params": [], "modifier": "none" } }],
                                "default": null, "is_synthetic": false
                            } } }
                        ], "where_predicates": [] },
                        "sig": { "inputs": [["handler", { "generic": "H" }]], "output": null }
                    } }
                }
            },
            "paths": {
                "1": ["Handler"],
                "2": ["Handler", "on_start"],
                "3": ["drive"]
            }
        });
        let text = json.to_string();
        let traits = parse_trait_defs(&text).unwrap();
        assert_eq!(traits.len(), 1);
        assert_eq!(traits[0].type_params, ["T"]);
        assert_eq!(traits[0].type_param_defaults, [Some(RnxTy::Unit)]);
        let items = parse_rustdoc_json(&text).unwrap();
        let drive = items.iter().find(|item| item.name == "drive").unwrap();
        assert_eq!(drive.trait_bounds.get("H"), Some(&vec!["Handler".to_string()]));
        assert_eq!(drive.trait_bound_args.get(&("H".to_string(), "Handler".to_string())), Some(&vec![RnxTy::I32]));
    }

    #[test]
    fn where_predicate_bounds_recover_generic_params_in_trait_args() {
        let generics = serde_json::json!({
            "params": [
                {"name": "'a", "kind": {"lifetime": {"outlives": []}}},
                {"name": "BG", "kind": {"type": {"bounds": [], "default": null, "is_synthetic": false}}}
            ],
            "where_predicates": [
                {"bound_predicate": {
                    "type": {"resolved_path": {"path": "Option", "args": {"angle_bracketed": {"args": [
                        {"type": {"borrowed_ref": {"lifetime": "'a", "is_mutable": false, "type": {"resolved_path": {"path": "BindGroup", "args": null}}}}}
                    ], "constraints": []}}}},
                    "bounds": [{"trait_bound": {"trait": {"path": "From", "args": {"angle_bracketed": {"args": [
                        {"type": {"generic": "BG"}}
                    ], "constraints": []}}}, "generic_params": [], "modifier": "none"}}],
                    "generic_params": []
                }}
            ]
        });
        let bounds = foreign_trait_bounds(Some(&generics));
        assert_eq!(bounds.get("BG"), Some(&vec!["From".to_string()]));
    }

    #[test]
    fn well_known_std_types_have_value_shapes() {
        for path in [
            "std::time::Instant",
            "std::num::NonZeroU32",
            "std::num::NonZeroUsize",
            "std::num::NonZeroIsize",
        ] {
            let value = serde_json::json!({ "resolved_path": { "path": path } });
            let RnxTy::Named { path: actual, args } = parse_ty(&value) else { panic!("not a named type: {path}") };
            assert_eq!(actual.join("::"), path);
            assert!(args.is_empty(), "{path}");
        }
        let non_null = serde_json::json!({
            "resolved_path": {
                "path": "std::ptr::NonNull",
                "args": { "angle_bracketed": { "args": [
                    { "type": { "resolved_path": { "path": "std::ffi::c_void" } } }
                ] } }
            }
        });
        let RnxTy::Named { path, args } = parse_ty(&non_null) else { panic!("NonNull must be named") };
        assert_eq!(path.join("::"), "std::ptr::NonNullCVoid");
        assert!(args.is_empty());
    }

    #[test]
    fn auto_traits_are_ignored_in_callable_and_trait_bounds() {
        let callable = parse_ty(&serde_json::json!({
            "impl_trait": [
                parenthesized("FnMut", serde_json::json!([]), serde_json::Value::Null),
                { "trait_bound": { "trait": { "path": "Send" } } }
            ]
        }));
        assert!(matches!(callable, RnxTy::Callback { kind: CallbackKind::FnMut, .. }), "{callable:?}");
        let generics = serde_json::json!({
            "params": [{ "name": "H", "kind": { "type": { "bounds": [
                { "trait_bound": { "trait": { "path": "Handler" } } },
                { "trait_bound": { "trait": { "path": "Send" } } }
            ] } } }],
            "where_predicates": []
        });
        assert_eq!(
            foreign_trait_bounds(Some(&generics)).get("H").cloned(),
            Some(vec!["Handler".to_string()])
        );
        let other = parse_ty(&serde_json::json!({
            "impl_trait": [
                parenthesized("Fn", serde_json::json!([]), serde_json::Value::Null),
                { "trait_bound": { "trait": { "path": "Clone" } } }
            ]
        }));
        assert!(matches!(&other, RnxTy::Unsupported(reason) if reason.contains("other bounds")), "{other:?}");
    }

    #[test]
    fn type_param_defaults_become_rust_monomorph_tuples() {
        let text = serde_json::json!({
            "format_version": 1,
            "root": "0:0",
            "index": {
                "0:1": {
                    "id": "0:1", "name": "LayoutContext", "visibility": "public",
                    "kind": {"struct": null},
                    "inner": {"struct": {"generics": {"params": [
                        {"name": "B", "kind": {"type": {
                            "bounds": [{"trait_bound": {"trait": {"path": "Brush"}}}],
                            "default": {"array": {"type": {"primitive": "u8"}}, "len": "4"}
                        }}}
                    ]}}}
                },
                "0:2": {
                    "id": "0:2", "name": "NoDefault", "visibility": "public",
                    "kind": {"struct": null},
                    "inner": {"struct": {"generics": {"params": [
                        {"name": "T", "kind": {"type": {"bounds": [], "default": null}}}
                    ]}}}
                }
            }
        })
        .to_string();
        let defaults = parse_type_param_defaults(&text);
        assert_eq!(defaults.get("LayoutContext"), Some(&vec!["i32".to_string()]));
        assert!(!defaults.contains_key("NoDefault"));
    }

    #[test]
    fn enum_variant_field_uses_defaulted_type_param() {
        let text = serde_json::json!({
            "format_version": 1,
            "root": "0:0",
            "index": {
                "0:1": {
                    "id": "0:1", "name": "Key", "visibility": "public",
                    "kind": {"enum": null}, "attrs": [], "docs": "",
                    "inner": {"enum": {
                        "generics": {"params": [
                            {"name": "Str", "kind": {"type": {"bounds": [], "default": {
                                "resolved_path": {"path": "smol_str::SmolStr", "name": "SmolStr", "id": 0, "args": null}
                            }}}}
                        ]},
                        "variants": ["0:2", "0:4"]
                    }}
                },
                "0:2": {
                    "id": "0:2", "name": "Character", "visibility": "default",
                    "kind": {"variant": null}, "attrs": [], "docs": "",
                    "inner": {"variant": {"kind": {"tuple": ["0:3"]}}}
                },
                "0:3": {
                    "id": "0:3", "name": null, "visibility": "default",
                    "kind": {"struct_field": null}, "attrs": [], "docs": "",
                    "inner": {"struct_field": {"generic": "Str"}}
                },
                "0:4": {
                    "id": "0:4", "name": "Enter", "visibility": "default",
                    "kind": {"variant": null}, "attrs": [], "docs": "",
                    "inner": {"variant": {"kind": "plain"}}
                }
            }
        })
        .to_string();
        let items = parse_rustdoc_json(&text).unwrap();
        let defaults = type_param_defaults_by_item(&text);
        assert_eq!(defaults.get("Key"), Some(&BTreeMap::from([(
            "Str".to_string(),
            RnxTy::Named { path: vec!["smol_str".to_string(), "SmolStr".to_string()], args: Vec::new() },
        )])));
        let key = items.iter().find(|item| item.name == "Key").unwrap();
        assert_eq!(
            key.shape,
            Some(TypeShape::Enum {
                type_params: vec!["Str".to_string()],
                variants: vec![
                    ("Character".to_string(), vec![RnxTy::Named {
                        path: vec!["smol_str".to_string(), "SmolStr".to_string()],
                        args: Vec::new(),
                    }]),
                    ("Enter".to_string(), Vec::new()),
                ],
                field_names: BTreeMap::new(),
            })
        );
    }

    #[test]
    fn field_without_a_default_stays_generic() {
        let text = serde_json::json!({
            "format_version": 1,
            "root": "0:0",
            "index": {
                "0:1": {
                    "id": "0:1", "name": "EventLoopClosed", "visibility": "public",
                    "kind": {"struct": null}, "attrs": [], "docs": "",
                    "inner": {"struct": {
                        "generics": {"params": [
                            {"name": "T", "kind": {"type": {"bounds": [], "default": null}}}
                        ]},
                        "kind": {"plain": {"fields": ["0:2"], "has_stripped_fields": false}}
                    }}
                },
                "0:2": {
                    "id": "0:2", "name": "error", "visibility": "public",
                    "kind": {"struct_field": null}, "attrs": [], "docs": "",
                    "inner": {"struct_field": {"resolved_path": {
                        "path": "Result", "name": "Result", "id": 0,
                        "args": {"angle_bracketed": {"args": [
                            {"type": {"tuple": []}},
                            {"type": {"resolved_path": {"path": "EventLoopClosed", "name": "EventLoopClosed", "id": 0,
                                "args": {"angle_bracketed": {"args": [{"type": {"generic": "T"}}]}}}}}
                        ]}}
                    }}}
                }
            }
        })
        .to_string();
        let items = parse_rustdoc_json(&text).unwrap();
        let closed = items.iter().find(|item| item.name == "EventLoopClosed").unwrap();
        assert_eq!(
            closed.shape,
            Some(TypeShape::Struct {
                type_params: vec!["T".to_string()],
                fields: vec![("error".to_string(), RnxTy::Result(
                    Box::new(RnxTy::Unit),
                    Box::new(RnxTy::Named {
                        path: vec!["EventLoopClosed".to_string()],
                        args: vec![RnxTy::Named { path: vec!["T".to_string()], args: Vec::new() }],
                    }),
                ))],
                all_public: true,
            })
        );
    }

    #[test]
    fn type_param_defaults_apply_recursively_and_skip_missing_ones() {
        let defaults = BTreeMap::from([(
            "Str".to_string(),
            RnxTy::Named { path: vec!["smol_str".to_string(), "SmolStr".to_string()], args: Vec::new() },
        )]);
        let mut ty = RnxTy::Result(
            Box::new(RnxTy::Tuple(vec![RnxTy::Named { path: vec!["Str".to_string()], args: Vec::new() }])),
            Box::new(RnxTy::Option(Box::new(RnxTy::Named { path: vec!["T".to_string()], args: Vec::new() }))),
        );
        apply_type_param_defaults(&mut ty, &defaults);
        assert_eq!(ty, RnxTy::Result(
            Box::new(RnxTy::Tuple(vec![RnxTy::Named {
                path: vec!["smol_str".to_string(), "SmolStr".to_string()],
                args: Vec::new(),
            }])),
            Box::new(RnxTy::Option(Box::new(RnxTy::Named { path: vec!["T".to_string()], args: Vec::new() }))),
        ));
    }

    const REEXPORT_JSON: &str = r##"{
      "root": "0:1",
      "index": {
        "0:1": {
          "id": "0:1", "name": "vello_cpu", "visibility": "public",
          "kind": {"module": null}, "attrs": [], "docs": "",
          "inner": {"module": {"items": ["0:2", "0:9", "0:20"]}}
        },
        "0:2": {
          "id": "0:2", "name": null, "visibility": "public",
          "kind": {"use": null}, "attrs": [], "docs": "",
          "inner": {"use": {"source": "vello_common::reexports::cpu", "name": "cpu", "id": "0:3", "is_glob": true}}
        },
        "0:3": {
          "id": "0:3", "name": "cpu", "visibility": "public",
          "kind": {"module": null}, "attrs": [], "docs": "",
          "inner": {"module": {"items": ["0:4", "0:6", "0:8"]}}
        },
        "0:4": {
          "id": "0:4", "name": "Rect", "visibility": "public",
          "kind": {"struct": null}, "attrs": [], "docs": "",
          "inner": {"struct": {"kind": {"plain": {"fields": [], "has_stripped_fields": true}}, "generics": {"params": []}}}
        },
        "0:6": {
          "id": "0:6", "name": "platform_impl", "visibility": "crate",
          "kind": {"module": null}, "attrs": [], "docs": "",
          "inner": {"module": {"items": ["0:7"]}}
        },
        "0:7": {
          "id": "0:7", "name": "Hidden", "visibility": "public",
          "kind": {"struct": null}, "attrs": [], "docs": "",
          "inner": {"struct": {"kind": {"plain": {"fields": [], "has_stripped_fields": true}}, "generics": {"params": []}}}
        },
        "0:8": {
          "id": "0:8", "name": null, "visibility": "public",
          "kind": {"use": null}, "attrs": [], "docs": "",
          "inner": {"use": {"source": "self::platform_impl", "name": "platform_impl", "id": "0:6", "is_glob": true}}
        },
        "0:9": {
          "id": "0:9", "name": "color", "visibility": "public",
          "kind": {"module": null}, "attrs": [], "docs": "",
          "inner": {"module": {"items": ["0:10", "0:21"]}}
        },
        "0:10": {
          "id": "0:10", "name": null, "visibility": "public",
          "kind": {"use": null}, "attrs": [], "docs": "",
          "inner": {"use": {"source": "palette", "name": "palette", "id": "0:11", "is_glob": true}}
        },
        "0:11": {
          "id": "0:11", "name": "palette", "visibility": "public",
          "kind": {"module": null}, "attrs": [], "docs": "",
          "inner": {"module": {"items": ["0:12"]}}
        },
        "0:12": {
          "id": "0:12", "name": "Rgba8", "visibility": "public",
          "kind": {"struct": null}, "attrs": [], "docs": "",
          "inner": {"struct": {"kind": {"plain": {"fields": [], "has_stripped_fields": true}}, "generics": {"params": []}}}
        },
        "0:15": {
          "id": "0:15", "name": "extra", "visibility": "public",
          "kind": {"module": null}, "attrs": [], "docs": "",
          "inner": {"module": {"items": ["0:16"]}}
        },
        "0:16": {
          "id": "0:16", "name": "Extra", "visibility": "public",
          "kind": {"struct": null}, "attrs": [], "docs": "",
          "inner": {"struct": {"kind": {"plain": {"fields": [], "has_stripped_fields": true}}, "generics": {"params": []}}}
        },
        "0:20": {
          "id": "0:20", "name": null, "visibility": "public",
          "kind": {"use": null}, "attrs": [], "docs": "",
          "inner": {"use": {"source": "extra", "name": "extra", "id": "0:15", "is_glob": true}}
        },
        "0:21": {
          "id": "0:21", "name": null, "visibility": "public",
          "kind": {"use": null}, "attrs": [], "docs": "",
          "inner": {"use": {"source": "crate::extra", "name": "extra", "id": "0:15", "is_glob": true}}
        }
      }
    }"##;

    #[test]
    fn glob_reexports_use_the_reexporting_module_path() {
        let doc: Value = serde_json::from_str(REEXPORT_JSON).unwrap();
        let paths = collect_public_paths(doc["index"].as_object().unwrap(), &doc["root"]);
        assert_eq!(paths.get("0:4"), Some(&vec!["Rect".to_string()]));
        assert_eq!(paths.get("0:12"), Some(&vec!["color".to_string(), "Rgba8".to_string()]));
        assert_eq!(paths.get("0:16"), Some(&vec!["color".to_string(), "Extra".to_string()]));
        assert_eq!(paths.get("0:7"), None);

        let items = parse_rustdoc_json(REEXPORT_JSON).unwrap();
        let rect = items.iter().find(|item| item.name == "Rect").unwrap();
        assert_eq!(rect.path, vec!["Rect".to_string()]);
        let rgba = items.iter().find(|item| item.name == "Rgba8").unwrap();
        assert_eq!(rgba.path, vec!["color".to_string(), "Rgba8".to_string()]);
        let hidden = items.iter().find(|item| item.name == "Hidden").unwrap();
        assert!(hidden.path.is_empty());
    }

    const PRIVATE_REEXPORT_JSON: &str = r##"{
      "root": "0:1",
      "paths": {
        "0:1": {"crate_id": 0, "path": ["probe"], "kind": "module"},
        "0:6": {"crate_id": 0, "path": ["probe", "api", "adapter", "Adapter"], "kind": "struct"},
        "0:10": {"crate_id": 0, "path": ["probe", "util", "init", "browser_supported"], "kind": "function"},
        "0:12": {"crate_id": 0, "path": ["probe", "plain", "Plain"], "kind": "struct"},
        "0:99": {"crate_id": 1, "path": ["other", "Thing"], "kind": "struct"}
      },
      "index": {
        "0:1": {
          "id": "0:1", "crate_id": 0, "name": "probe", "visibility": "public",
          "kind": {"module": null}, "attrs": [], "docs": "",
          "inner": {"module": {"items": ["0:2", "0:7", "0:11"]}}
        },
        "0:2": {
          "id": "0:2", "crate_id": 0, "name": null, "visibility": "public",
          "kind": {"use": null}, "attrs": [], "docs": "",
          "inner": {"use": {"source": "api", "name": "api", "id": "0:3", "is_glob": true}}
        },
        "0:3": {
          "id": "0:3", "crate_id": 0, "name": "api", "visibility": "crate",
          "kind": {"module": null}, "attrs": [], "docs": "",
          "inner": {"module": {"items": ["0:4"]}}
        },
        "0:4": {
          "id": "0:4", "crate_id": 0, "name": null, "visibility": "public",
          "kind": {"use": null}, "attrs": [], "docs": "",
          "inner": {"use": {"source": "adapter", "name": "adapter", "id": "0:5", "is_glob": true}}
        },
        "0:5": {
          "id": "0:5", "crate_id": 0, "name": "adapter", "visibility": "crate",
          "kind": {"module": null}, "attrs": [], "docs": "",
          "inner": {"module": {"items": ["0:6"]}}
        },
        "0:6": {
          "id": "0:6", "crate_id": 0, "name": "Adapter", "visibility": "public",
          "kind": {"struct": null}, "attrs": [], "docs": "",
          "inner": {"struct": {"kind": {"plain": {"fields": [], "has_stripped_fields": true}}, "generics": {"params": []}}}
        },
        "0:7": {
          "id": "0:7", "crate_id": 0, "name": "util", "visibility": "public",
          "kind": {"module": null}, "attrs": [], "docs": "",
          "inner": {"module": {"items": ["0:8"]}}
        },
        "0:8": {
          "id": "0:8", "crate_id": 0, "name": null, "visibility": "public",
          "kind": {"use": null}, "attrs": [], "docs": "",
          "inner": {"use": {"source": "init", "name": "init", "id": "0:9", "is_glob": true}}
        },
        "0:9": {
          "id": "0:9", "crate_id": 0, "name": "init", "visibility": "crate",
          "kind": {"module": null}, "attrs": [], "docs": "",
          "inner": {"module": {"items": ["0:10"]}}
        },
        "0:10": {
          "id": "0:10", "crate_id": 0, "name": "browser_supported", "visibility": "public",
          "kind": {"function": null}, "attrs": [], "docs": "",
          "inner": {"function": {"sig": {"inputs": [], "output": null, "is_c_variadic": false}, "generics": {"params": []}, "header": {}}}
        },
        "0:11": {
          "id": "0:11", "crate_id": 0, "name": "plain", "visibility": "public",
          "kind": {"module": null}, "attrs": [], "docs": "",
          "inner": {"module": {"items": ["0:12"]}}
        },
        "0:12": {
          "id": "0:12", "crate_id": 0, "name": "Plain", "visibility": "public",
          "kind": {"struct": null}, "attrs": [], "docs": "",
          "inner": {"struct": {"kind": {"plain": {"fields": [], "has_stripped_fields": true}}, "generics": {"params": []}}}
        },
        "0:13": {
          "id": "0:13", "crate_id": 0, "name": "secret", "visibility": "crate",
          "kind": {"module": null}, "attrs": [], "docs": "",
          "inner": {"module": {"items": ["0:14"]}}
        },
        "0:14": {
          "id": "0:14", "crate_id": 0, "name": "Hidden", "visibility": "public",
          "span": {"filename": "/src/secret.rs"},
          "kind": {"struct": null}, "attrs": [], "docs": "",
          "inner": {"struct": {"kind": {"plain": {"fields": [], "has_stripped_fields": true}}, "generics": {"params": []}}}
        }
      }
    }"##;

    #[test]
    fn cross_crate_alias_resolution_keeps_locally_defined_type_arg() {
        let ext_root = serde_json::json!({
            "root": "0:0",
            "index": {
                "0:0": {"id": "0:0", "name": "core", "visibility": "public",
                    "inner": {"module": {"items": ["0:1"]}}},
                "0:1": {"id": "0:1", "name": "SubmissionIndex", "visibility": "public",
                    "inner": {"type_alias": {
                        "type": {"resolved_path": {"path": "hal::FenceValue", "name": "FenceValue", "id": "9:9", "args": null}},
                        "generics": {"params": [], "where_predicates": []}
                    }}}
            },
            "paths": {
                "0:1": {"crate_id": 0, "path": ["core", "SubmissionIndex"]}
            },
            "external_crates": {}
        });
        let index_struct = RustItem {
            name: "SubmissionIndex".to_string(),
            kind: RustItemKind::Struct,
            shape: Some(TypeShape::Struct { type_params: Vec::new(), fields: Vec::new(), all_public: true }),
            ..Default::default()
        };
        let mut poll = RustItem::default();
        poll.name = "poll".to_string();
        poll.kind = RustItemKind::Method;
        poll.owner = Some("Device".to_string());
        poll.typed_signature = Some(FnSig {
            params: vec![(
                "poll_type".to_string(),
                RnxTy::Named {
                    path: vec!["wgpu_types".to_string(), "PollType".to_string()],
                    args: vec![named("SubmissionIndex")],
                },
            )],
            result: None,
        });
        let mut items = vec![index_struct.clone(), poll.clone()];
        resolve_aliases_from_value(&mut items, &ext_root);
        let sig = items[1].typed_signature.as_ref().unwrap();
        assert_eq!(
            sig.params[0].1,
            RnxTy::Named {
                path: vec!["wgpu_types".to_string(), "PollType".to_string()],
                args: vec![named("SubmissionIndex")],
            }
        );
        let mut items = vec![poll];
        resolve_aliases_from_value(&mut items, &ext_root);
        let sig = items[0].typed_signature.as_ref().unwrap();
        assert_eq!(
            sig.params[0].1,
            RnxTy::Named {
                path: vec!["wgpu_types".to_string(), "PollType".to_string()],
                args: vec![RnxTy::Named { path: vec!["hal".to_string(), "FenceValue".to_string()], args: Vec::new() }],
            }
        );
        let _ = index_struct;
    }

    #[test]
    fn pub_use_routes_skip_private_uses_and_follow_globs() {
        let direct = serde_json::json!({
            "root": "0:0",
            "index": {
                "0:0": {"id": "0:0", "name": "direct", "visibility": "public",
                    "inner": {"module": {"items": ["0:1", "0:2", "0:3"]}}},
                "0:1": {"id": "0:1", "name": "Widget", "visibility": "public",
                    "inner": {"use": {"id": "9:2", "name": "Widget", "is_glob": false}}},
                "0:2": {"id": "0:2", "name": "Secret", "visibility": "default",
                    "inner": {"use": {"id": "9:3", "name": "Secret", "is_glob": false}}},
                "0:3": {"id": "0:3", "name": "ext", "visibility": "public",
                    "inner": {"use": {"id": "9:0", "name": "", "is_glob": true}}}
            },
            "paths": {
                "9:0": {"crate_id": 1, "path": ["ext"]},
                "9:2": {"crate_id": 1, "path": ["ext", "deep", "Widget"]},
                "9:3": {"crate_id": 1, "path": ["ext", "Secret"]}
            },
            "external_crates": {"1": {"name": "ext"}}
        });
        let ext = serde_json::json!({
            "root": "0:0",
            "index": {
                "0:0": {"id": "0:0", "name": "ext", "visibility": "public",
                    "inner": {"module": {"items": ["0:1"]}}},
                "0:1": {"id": "0:1", "name": "Gadget", "visibility": "public",
                    "inner": {"struct": {"kind": {"plain": {"fields": [], "has_stripped_fields": false}}, "generics": {"params": []}}}}
            },
            "paths": {
                "0:0": {"crate_id": 0, "path": ["ext"]},
                "0:1": {"crate_id": 0, "path": ["ext", "Gadget"]}
            },
            "external_crates": {}
        });
        let docs = vec![
            ("direct", &direct),
            ("ext", &ext),
        ];
        let routes = pub_use_routes("direct", &docs);
        assert_eq!(
            routes.get(&vec!["ext".to_string(), "deep".to_string(), "Widget".to_string()]),
            Some(&vec!["Widget".to_string()])
        );
        assert!(!routes.contains_key(&vec!["ext".to_string(), "Secret".to_string()]));
        assert_eq!(
            routes.get(&vec!["ext".to_string(), "Gadget".to_string()]),
            Some(&vec!["Gadget".to_string()])
        );
    }

    #[test]
    fn pub_use_routes_chain_through_intermediate_reexport_modules() {
        let direct = serde_json::json!({
            "root": "0:0",
            "index": {
                "0:0": {"id": "0:0", "name": "direct", "visibility": "public",
                    "inner": {"module": {"items": ["0:1"]}}},
                "0:1": {"id": "0:1", "name": "cpu", "visibility": "public",
                    "inner": {"use": {"id": "8:1", "name": "", "is_glob": true}}}
            },
            "paths": {
                "8:1": {"crate_id": 2, "path": ["mid", "reexports", "cpu"]}
            },
            "external_crates": {"2": {"name": "mid"}}
        });
        let mid = serde_json::json!({
            "root": "0:0",
            "index": {
                "0:0": {"id": "0:0", "name": "mid", "visibility": "public",
                    "inner": {"module": {"items": ["0:1"]}}},
                "0:1": {"id": "0:1", "name": "reexports", "visibility": "public",
                    "inner": {"module": {"items": ["0:2"]}}},
                "0:2": {"id": "0:2", "name": "cpu", "visibility": "public",
                    "inner": {"module": {"items": ["0:3", "0:4"]}}},
                "0:3": {"id": "0:3", "name": "shared", "visibility": "public",
                    "inner": {"use": {"id": "0:5", "name": "", "is_glob": true}}},
                "0:4": {"id": "0:4", "name": "PixmapMut", "visibility": "public",
                    "inner": {"use": {"id": "0:6", "name": "PixmapMut", "is_glob": false}}},
                "0:5": {"id": "0:5", "name": "shared", "visibility": "public",
                    "inner": {"module": {"items": ["0:7"]}}},
                "0:6": {"id": "0:6", "name": "PixmapMut", "visibility": "public",
                    "inner": {"struct": {"kind": {"plain": {"fields": [], "has_stripped_fields": true}}, "generics": {"params": []}}}},
                "0:7": {"id": "0:7", "name": "kurbo", "visibility": "public",
                    "inner": {"use": {"id": "9:0", "name": "kurbo", "is_glob": false}}}
            },
            "paths": {
                "0:0": {"crate_id": 0, "path": ["mid"]},
                "0:1": {"crate_id": 0, "path": ["mid", "reexports"]},
                "0:2": {"crate_id": 0, "path": ["mid", "reexports", "cpu"]},
                "0:5": {"crate_id": 0, "path": ["mid", "reexports", "shared"]},
                "0:6": {"crate_id": 0, "path": ["mid", "pixmap", "PixmapMut"]},
                "9:0": {"crate_id": 3, "path": ["kurbo"]}
            },
            "external_crates": {"3": {"name": "kurbo"}}
        });
        let kurbo = serde_json::json!({
            "root": "0:0",
            "index": {
                "0:0": {"id": "0:0", "name": "kurbo", "visibility": "public",
                    "inner": {"module": {"items": ["0:1", "0:2"]}}},
                "0:1": {"id": "0:1", "name": "Rect", "visibility": "public",
                    "inner": {"use": {"id": "0:3", "name": "Rect", "is_glob": false}}},
                "0:2": {"id": "0:2", "name": "geometry", "visibility": "public",
                    "inner": {"module": {"items": ["0:3"]}}},
                "0:3": {"id": "0:3", "name": "Rect", "visibility": "public",
                    "inner": {"struct": {"kind": {"plain": {"fields": [], "has_stripped_fields": false}}, "generics": {"params": []}}}}
            },
            "paths": {
                "0:0": {"crate_id": 0, "path": ["kurbo"]},
                "0:1": {"crate_id": 0, "path": ["kurbo", "Rect"]},
                "0:2": {"crate_id": 0, "path": ["kurbo", "geometry"]},
                "0:3": {"crate_id": 0, "path": ["kurbo", "geometry", "Rect"]}
            },
            "external_crates": {}
        });
        let docs = vec![
            ("direct", &direct),
            ("mid", &mid),
            ("kurbo", &kurbo),
        ];
        let routes = pub_use_routes("direct", &docs);
        assert_eq!(
            routes.get(&vec!["kurbo".to_string(), "geometry".to_string(), "Rect".to_string()]),
            Some(&vec!["kurbo".to_string(), "Rect".to_string()])
        );
        assert_eq!(
            routes.get(&vec!["mid".to_string(), "pixmap".to_string(), "PixmapMut".to_string()]),
            Some(&vec!["PixmapMut".to_string()])
        );
    }

    #[test]
    fn pub_use_routes_glob_to_a_pruned_module_uses_its_crate_root() {
        let direct = serde_json::json!({
            "root": "0:0",
            "index": {
                "0:0": {"id": "0:0", "name": "direct", "visibility": "public",
                    "inner": {"module": {"items": ["0:1"]}}},
                "0:1": {"id": "0:1", "name": "cpu", "visibility": "public",
                    "inner": {"use": {"id": "8:1", "name": "", "is_glob": true}}}
            },
            "paths": {
                "8:1": {"crate_id": 2, "path": ["mid", "reexports", "cpu"]}
            },
            "external_crates": {"2": {"name": "mid"}}
        });
        let mid = serde_json::json!({
            "root": "0:0",
            "index": {
                "0:0": {"id": "0:0", "name": "mid", "visibility": "public",
                    "inner": {"module": {"items": ["0:1"]}}},
                "0:1": {"id": "0:1", "name": "kurbo", "visibility": "public",
                    "inner": {"use": {"id": "9:0", "name": "kurbo", "is_glob": false}}}
            },
            "paths": {
                "0:0": {"crate_id": 0, "path": ["mid"]},
                "9:0": {"crate_id": 3, "path": ["kurbo"]}
            },
            "external_crates": {"3": {"name": "kurbo"}}
        });
        let kurbo = serde_json::json!({
            "root": "0:0",
            "index": {
                "0:0": {"id": "0:0", "name": "kurbo", "visibility": "public",
                    "inner": {"module": {"items": ["0:1", "0:2"]}}},
                "0:1": {"id": "0:1", "name": "Rect", "visibility": "public",
                    "inner": {"use": {"id": "0:3", "name": "Rect", "is_glob": false}}},
                "0:2": {"id": "0:2", "name": "geometry", "visibility": "public",
                    "inner": {"module": {"items": ["0:3"]}}},
                "0:3": {"id": "0:3", "name": "Rect", "visibility": "public",
                    "inner": {"struct": {"kind": {"plain": {"fields": [], "has_stripped_fields": false}}, "generics": {"params": []}}}}
            },
            "paths": {
                "0:0": {"crate_id": 0, "path": ["kurbo"]},
                "0:1": {"crate_id": 0, "path": ["kurbo", "Rect"]},
                "0:2": {"crate_id": 0, "path": ["kurbo", "geometry"]},
                "0:3": {"crate_id": 0, "path": ["kurbo", "geometry", "Rect"]}
            },
            "external_crates": {}
        });
        let docs = vec![
            ("direct", &direct),
            ("mid", &mid),
            ("kurbo", &kurbo),
        ];
        let routes = pub_use_routes("direct", &docs);
        assert_eq!(
            routes.get(&vec!["kurbo".to_string(), "geometry".to_string(), "Rect".to_string()]),
            Some(&vec!["kurbo".to_string(), "Rect".to_string()])
        );
    }

    #[test]
    fn pub_use_routes_pruned_glob_flattens_defining_submodule_for_flat_types() {
        let direct = serde_json::json!({
            "root": "0:0",
            "index": {
                "0:0": {"id": "0:0", "name": "direct", "visibility": "public",
                    "inner": {"module": {"items": ["0:1"]}}},
                "0:1": {"id": "0:1", "name": "cpu", "visibility": "public",
                    "inner": {"use": {"id": "8:1", "name": "", "is_glob": true}}}
            },
            "paths": {
                "8:1": {"crate_id": 2, "path": ["ext", "reexports", "cpu"]}
            },
            "external_crates": {"2": {"name": "ext"}}
        });
        let ext = serde_json::json!({
            "root": "0:0",
            "index": {
                "0:0": {"id": "0:0", "name": "ext", "visibility": "public",
                    "inner": {"module": {"items": ["0:1"]}}},
                "0:1": {"id": "0:1", "name": "submod", "visibility": "public",
                    "inner": {"module": {"items": ["0:2"]}}},
                "0:2": {"id": "0:2", "name": "Widget", "visibility": "public",
                    "inner": {"struct": {"kind": {"plain": {"fields": [], "has_stripped_fields": true}}, "generics": {"params": []}}}}
            },
            "paths": {
                "0:0": {"crate_id": 0, "path": ["ext"]},
                "0:1": {"crate_id": 0, "path": ["ext", "submod"]},
                "0:2": {"crate_id": 0, "path": ["ext", "submod", "Widget"]}
            },
            "external_crates": {}
        });
        let docs = vec![
            ("direct", &direct),
            ("ext", &ext),
        ];
        let routes = pub_use_routes("direct", &docs);
        assert_eq!(
            routes.get(&vec!["ext".to_string(), "submod".to_string(), "Widget".to_string()]),
            Some(&vec!["Widget".to_string()])
        );
    }

    #[test]
    fn pub_use_routes_pruned_glob_flattens_entry_referenced_submodule_segment() {
        let direct = serde_json::json!({
            "root": "0:0",
            "index": {
                "0:0": {"id": "0:0", "name": "direct", "visibility": "public",
                    "inner": {"module": {"items": ["0:1"]}}},
                "0:1": {"id": "0:1", "name": "cpu", "visibility": "public",
                    "inner": {"use": {"id": "8:1", "name": "", "is_glob": true}}}
            },
            "paths": {
                "8:1": {"crate_id": 2, "path": ["mid", "reexports", "cpu"]},
                "8:2": {"crate_id": 2, "path": ["mid", "filter_effects", "EdgeMode"]}
            },
            "external_crates": {"2": {"name": "mid"}}
        });
        let mid = serde_json::json!({
            "root": "0:0",
            "index": {
                "0:0": {"id": "0:0", "name": "mid", "visibility": "public",
                    "inner": {"module": {"items": ["0:1"]}}},
                "0:1": {"id": "0:1", "name": "filter_effects", "visibility": "public",
                    "inner": {"module": {"items": ["0:2", "0:3"]}}},
                "0:2": {"id": "0:2", "name": "FilterPrimitive", "visibility": "public",
                    "inner": {"enum": {"variants": [], "generics": {"params": []}}}},
                "0:3": {"id": "0:3", "name": "EdgeMode", "visibility": "public",
                    "inner": {"enum": {"variants": [], "generics": {"params": []}}}}
            },
            "paths": {
                "0:0": {"crate_id": 0, "path": ["mid"]},
                "0:1": {"crate_id": 0, "path": ["mid", "filter_effects"]},
                "0:2": {"crate_id": 0, "path": ["mid", "filter_effects", "FilterPrimitive"]},
                "0:3": {"crate_id": 0, "path": ["mid", "filter_effects", "EdgeMode"]}
            },
            "external_crates": {}
        });
        let docs = vec![
            ("direct", &direct),
            ("mid", &mid),
        ];
        let routes = pub_use_routes("direct", &docs);
        assert_eq!(
            routes.get(&vec!["mid".to_string(), "filter_effects".to_string(), "FilterPrimitive".to_string()]),
            Some(&vec!["FilterPrimitive".to_string()])
        );
    }

    #[test]
    fn pub_use_routes_pruned_glob_keeps_named_module_segment() {
        let direct = serde_json::json!({
            "root": "0:0",
            "index": {
                "0:0": {"id": "0:0", "name": "direct", "visibility": "public",
                    "inner": {"module": {"items": ["0:1"]}}},
                "0:1": {"id": "0:1", "name": "cpu", "visibility": "public",
                    "inner": {"use": {"id": "8:1", "name": "", "is_glob": true}}}
            },
            "paths": {
                "8:1": {"crate_id": 2, "path": ["ext", "reexports", "cpu"]}
            },
            "external_crates": {"2": {"name": "ext"}}
        });
        let ext = serde_json::json!({
            "root": "0:0",
            "index": {
                "0:0": {"id": "0:0", "name": "ext", "visibility": "public",
                    "inner": {"module": {"items": ["0:1"]}}},
                "0:1": {"id": "0:1", "name": "sub", "visibility": "public",
                    "inner": {"use": {"id": "9:0", "name": "sub", "is_glob": false}}}
            },
            "paths": {
                "0:0": {"crate_id": 0, "path": ["ext"]},
                "9:0": {"crate_id": 3, "path": ["other", "sub"]}
            },
            "external_crates": {"3": {"name": "other"}}
        });
        let other = serde_json::json!({
            "root": "0:0",
            "index": {
                "0:0": {"id": "0:0", "name": "other", "visibility": "public",
                    "inner": {"module": {"items": ["0:1"]}}},
                "0:1": {"id": "0:1", "name": "sub", "visibility": "public",
                    "inner": {"module": {"items": ["0:2"]}}},
                "0:2": {"id": "0:2", "name": "Widget", "visibility": "public",
                    "inner": {"struct": {"kind": {"plain": {"fields": [], "has_stripped_fields": false}}, "generics": {"params": []}}}}
            },
            "paths": {
                "0:0": {"crate_id": 0, "path": ["other"]},
                "0:1": {"crate_id": 0, "path": ["other", "sub"]},
                "0:2": {"crate_id": 0, "path": ["other", "sub", "Widget"]}
            },
            "external_crates": {}
        });
        let docs = vec![
            ("direct", &direct),
            ("ext", &ext),
            ("other", &other),
        ];
        let routes = pub_use_routes("direct", &docs);
        assert_eq!(
            routes.get(&vec!["other".to_string(), "sub".to_string(), "Widget".to_string()]),
            Some(&vec!["sub".to_string(), "Widget".to_string()])
        );
    }

    #[test]
    fn resolved_routes_use_hidden_evidence_for_module_and_flat_reexports() {
        let direct = serde_json::json!({
            "root": "0:0",
            "index": {
                "0:0": {"id": "0:0", "name": "direct", "visibility": "public",
                    "inner": {"module": {"items": ["0:1"]}}},
                "0:1": {"id": "0:1", "name": "cpu", "visibility": "public",
                    "inner": {"use": {"id": "8:1", "name": "", "is_glob": true}}}
            },
            "paths": {
                "8:1": {"crate_id": 2, "path": ["mid", "reexports", "cpu"]}
            },
            "external_crates": {"2": {"name": "mid"}}
        });
        let mid_normal = serde_json::json!({
            "root": "0:0",
            "index": {
                "0:0": {"id": "0:0", "name": "mid", "visibility": "public",
                    "inner": {"module": {"items": ["0:1", "0:2", "0:3"]}}},
                "0:1": {"id": "0:1", "name": "filter_effects", "visibility": "public",
                    "inner": {"module": {"items": ["0:4"]}}},
                "0:2": {"id": "0:2", "name": "pixmap", "visibility": "public",
                    "inner": {"module": {"items": ["0:5"]}}},
                "0:3": {"id": "0:3", "name": "fearless_simd", "visibility": "public",
                    "inner": {"use": {"id": "9:1", "name": "fearless_simd", "is_glob": false}}},
                "0:4": {"id": "0:4", "name": "FilterPrimitive", "visibility": "public",
                    "inner": {"enum": {"variants": [], "generics": {"params": []}}}},
                "0:5": {"id": "0:5", "name": "Pixmap", "visibility": "public",
                    "inner": {"struct": {"kind": {"plain": {"fields": [], "has_stripped_fields": true}}, "generics": {"params": []}}}}
            },
            "paths": {
                "0:0": {"crate_id": 0, "path": ["mid"]},
                "0:1": {"crate_id": 0, "path": ["mid", "filter_effects"]},
                "0:2": {"crate_id": 0, "path": ["mid", "pixmap"]},
                "0:4": {"crate_id": 0, "path": ["mid", "filter_effects", "FilterPrimitive"]},
                "0:5": {"crate_id": 0, "path": ["mid", "pixmap", "Pixmap"]},
                "9:1": {"crate_id": 3, "path": ["fearless_simd"]}
            },
            "external_crates": {"3": {"name": "fearless_simd"}}
        });
        let mid_hidden = serde_json::json!({
            "root": "0:0",
            "index": {
                "0:0": {"id": "0:0", "name": "mid", "visibility": "public",
                    "inner": {"module": {"items": ["0:1", "0:2", "0:3", "0:6"]}}},
                "0:1": {"id": "0:1", "name": "filter_effects", "visibility": "public",
                    "inner": {"module": {"items": ["0:4"]}}},
                "0:2": {"id": "0:2", "name": "pixmap", "visibility": "public",
                    "inner": {"module": {"items": ["0:5"]}}},
                "0:3": {"id": "0:3", "name": "fearless_simd", "visibility": "public",
                    "inner": {"use": {"id": "9:1", "name": "fearless_simd", "is_glob": false}}},
                "0:4": {"id": "0:4", "name": "FilterPrimitive", "visibility": "public",
                    "inner": {"enum": {"variants": [], "generics": {"params": []}}}},
                "0:5": {"id": "0:5", "name": "Pixmap", "visibility": "public",
                    "inner": {"struct": {"kind": {"plain": {"fields": [], "has_stripped_fields": true}}, "generics": {"params": []}}}},
                "0:6": {"id": "0:6", "name": "reexports", "visibility": "public", "attrs": ["#[doc(hidden)]"],
                    "inner": {"module": {"items": ["0:7"]}}},
                "0:7": {"id": "0:7", "name": "cpu", "visibility": "public",
                    "inner": {"module": {"items": ["0:8"]}}},
                "0:8": {"id": "0:8", "name": "shared", "visibility": "public",
                    "inner": {"use": {"id": "0:9", "name": "", "is_glob": true}}},
                "0:9": {"id": "0:9", "name": "shared", "visibility": {"restricted": {"parent": "0:6", "path": "::reexports"}},
                    "inner": {"module": {"items": ["0:10", "0:11", "0:12"]}}},
                "0:10": {"id": "0:10", "name": "filter_effects", "visibility": "public",
                    "inner": {"use": {"id": "0:1", "name": "filter_effects", "is_glob": false}}},
                "0:11": {"id": "0:11", "name": "Pixmap", "visibility": "public",
                    "inner": {"use": {"id": "0:5", "name": "Pixmap", "is_glob": false}}},
                "0:12": {"id": "0:12", "name": "kurbo", "visibility": "public",
                    "inner": {"use": {"id": "9:0", "name": "kurbo", "is_glob": false}}}
            },
            "paths": {
                "0:0": {"crate_id": 0, "path": ["mid"]},
                "0:1": {"crate_id": 0, "path": ["mid", "filter_effects"]},
                "0:2": {"crate_id": 0, "path": ["mid", "pixmap"]},
                "0:4": {"crate_id": 0, "path": ["mid", "filter_effects", "FilterPrimitive"]},
                "0:5": {"crate_id": 0, "path": ["mid", "pixmap", "Pixmap"]},
                "0:6": {"crate_id": 0, "path": ["mid", "reexports"]},
                "0:7": {"crate_id": 0, "path": ["mid", "reexports", "cpu"]},
                "9:0": {"crate_id": 3, "path": ["kurbo"]},
                "9:1": {"crate_id": 3, "path": ["fearless_simd"]}
            },
            "external_crates": {"3": {"name": "fearless_simd"}}
        });
        let kurbo = serde_json::json!({
            "root": "0:0",
            "index": {
                "0:0": {"id": "0:0", "name": "kurbo", "visibility": "public",
                    "inner": {"module": {"items": ["0:1"]}}},
                "0:1": {"id": "0:1", "name": "geometry", "visibility": "public",
                    "inner": {"module": {"items": ["0:2"]}}},
                "0:2": {"id": "0:2", "name": "Rect", "visibility": "public",
                    "inner": {"struct": {"kind": {"plain": {"fields": [], "has_stripped_fields": false}}, "generics": {"params": []}}}}
            },
            "paths": {
                "0:0": {"crate_id": 0, "path": ["kurbo"]},
                "0:1": {"crate_id": 0, "path": ["kurbo", "geometry"]},
                "0:2": {"crate_id": 0, "path": ["kurbo", "geometry", "Rect"]}
            },
            "external_crates": {}
        });
        let fearless = serde_json::json!({
            "root": "0:0",
            "index": {
                "0:0": {"id": "0:0", "name": "fearless_simd", "visibility": "public",
                    "inner": {"module": {"items": ["0:1"]}}},
                "0:1": {"id": "0:1", "name": "Simd", "visibility": "public",
                    "inner": {"trait": {"items": [], "generics": {"params": []}}}}
            },
            "paths": {
                "0:0": {"crate_id": 0, "path": ["fearless_simd"]},
                "0:1": {"crate_id": 0, "path": ["fearless_simd", "Simd"]}
            },
            "external_crates": {}
        });
        let normal_docs = vec![("direct", &direct), ("mid", &mid_normal), ("kurbo", &kurbo), ("fearless_simd", &fearless)];
        let evidence_docs = vec![("direct", &direct), ("mid", &mid_hidden), ("kurbo", &kurbo), ("fearless_simd", &fearless)];
        let (routes, _) = pub_use_routes_resolved("direct", &normal_docs, &evidence_docs);
        assert_eq!(
            routes.get(&vec!["mid".to_string(), "filter_effects".to_string(), "FilterPrimitive".to_string()]),
            Some(&vec!["filter_effects".to_string(), "FilterPrimitive".to_string()])
        );
        assert_eq!(
            routes.get(&vec!["mid".to_string(), "pixmap".to_string(), "Pixmap".to_string()]),
            Some(&vec!["Pixmap".to_string()])
        );
        assert_eq!(
            routes.get(&vec!["kurbo".to_string(), "geometry".to_string(), "Rect".to_string()]),
            Some(&vec!["kurbo".to_string(), "geometry".to_string(), "Rect".to_string()])
        );
        assert!(!routes.contains_key(&vec!["fearless_simd".to_string(), "Simd".to_string()]));
        let (normal_only, _) = pub_use_routes_resolved("direct", &normal_docs, &normal_docs);
        assert!(!normal_only.contains_key(&vec!["mid".to_string(), "filter_effects".to_string(), "FilterPrimitive".to_string()]));
        assert!(pruned_glob_target_crates(&normal_docs, false).contains("mid"));
    }

    #[test]
    fn private_definition_paths_become_public_reexports() {
        let doc: Value = serde_json::from_str(PRIVATE_REEXPORT_JSON).unwrap();
        let canonical = collect_canonical_paths(
            doc["index"].as_object().unwrap(),
            &doc["root"],
            doc["paths"].as_object(),
        );
        assert_eq!(canonical.get("0:6"), Some(&vec!["Adapter".to_string()]));
        assert_eq!(canonical.get("0:10"), Some(&vec!["util".to_string(), "browser_supported".to_string()]));
        assert_eq!(canonical.get("0:12"), Some(&vec!["plain".to_string(), "Plain".to_string()]));
        assert!(!canonical.contains_key("0:14"));

        let items = parse_rustdoc_json(PRIVATE_REEXPORT_JSON).unwrap();
        let adapter = items.iter().find(|item| item.name == "Adapter").unwrap();
        assert_eq!(adapter.rust_def_path, vec!["Adapter".to_string()]);
        let function = items.iter().find(|item| item.name == "browser_supported").unwrap();
        assert_eq!(function.rust_def_path, vec!["util".to_string(), "browser_supported".to_string()]);
    }

    #[test]
    fn non_reexported_java_style_path_text_is_unchanged() {
        let items = parse_rustdoc_json(PRIVATE_REEXPORT_JSON).unwrap();
        let plain = items.iter().find(|item| item.name == "Plain").unwrap();
        assert_eq!(plain.path, vec!["plain".to_string(), "Plain".to_string()]);
        assert_eq!(plain.rust_def_path, vec!["plain".to_string(), "Plain".to_string()]);
        let hidden = items.iter().find(|item| item.name == "Hidden").unwrap();
        assert!(hidden.path.is_empty());
        assert_eq!(hidden.rust_def_path, vec!["secret".to_string(), "Hidden".to_string()]);
    }

    #[test]
    fn rustdoc_value_cache_reuses_same_text_and_reparses_changed_text() {
        let first_text = r#"{"index":{},"root":null,"paths":{},"external_crates":{},"crate":"rd_cache_probe_a"}"#;
        let changed_text = r#"{"index":{},"root":null,"paths":{},"external_crates":{},"crate":"rd_cache_probe_b"}"#;
        assert_eq!(first_text.len(), changed_text.len());
        let parses_before = RUSTDOC_VALUE_PARSES.load(Ordering::Relaxed);
        let first = cached_rustdoc_value(first_text).unwrap();
        let repeat = cached_rustdoc_value(first_text).unwrap();
        assert!(Arc::ptr_eq(&first, &repeat));
        assert_eq!(RUSTDOC_VALUE_PARSES.load(Ordering::Relaxed) - parses_before, 1);
        let changed = cached_rustdoc_value(changed_text).unwrap();
        assert!(!Arc::ptr_eq(&first, &changed));
        assert_ne!(first, changed);
        assert_eq!(RUSTDOC_VALUE_PARSES.load(Ordering::Relaxed) - parses_before, 2);
        let repeat_first = cached_rustdoc_value(first_text).unwrap();
        assert!(Arc::ptr_eq(&first, &repeat_first));
        assert_eq!(RUSTDOC_VALUE_PARSES.load(Ordering::Relaxed) - parses_before, 2);
    }

    #[test]
    fn rustdoc_value_cache_content_fallback_distinguishes_unsampled_difference() {
        let head = "a".repeat(10_000);
        let tail = "b".repeat(20_000);
        let make = |marker: &str| {
            format!(r#"{{"index":{{}},"root":null,"paths":{{}},"external_crates":{{}},"crate":"{head}{marker}{tail}"}}"#)
        };
        let first_text = make("x");
        let changed_text = make("y");
        assert_eq!(first_text.len(), changed_text.len());
        assert_eq!(
            rustdoc_text_fingerprint(&first_text),
            rustdoc_text_fingerprint(&changed_text)
        );
        let parses_before = RUSTDOC_VALUE_PARSES.load(Ordering::Relaxed);
        let first = cached_rustdoc_value(&first_text).unwrap();
        let changed = cached_rustdoc_value(&changed_text).unwrap();
        assert!(!Arc::ptr_eq(&first, &changed));
        assert_ne!(first, changed);
        assert_eq!(RUSTDOC_VALUE_PARSES.load(Ordering::Relaxed) - parses_before, 2);
        let repeat_changed = cached_rustdoc_value(&changed_text).unwrap();
        assert!(Arc::ptr_eq(&changed, &repeat_changed));
        let repeat_first = cached_rustdoc_value(&first_text).unwrap();
        assert!(Arc::ptr_eq(&first, &repeat_first));
        assert_eq!(RUSTDOC_VALUE_PARSES.load(Ordering::Relaxed) - parses_before, 2);
    }

    #[test]
    fn rustdoc_value_cache_at_path_invalidates_stale_file_entry() {
        let path = std::env::temp_dir().join(format!(
            "rnx-docs-cache-{}-at-path.json",
            std::process::id()
        ));
        let first_text = r#"{"index":{},"root":null,"paths":{},"external_crates":{},"crate":"rd_cache_at_path_a"}"#;
        let changed_text = r#"{"index":{},"root":null,"paths":{},"external_crates":{},"crate":"rd_cache_at_path_b"}"#;
        std::fs::write(&path, first_text).unwrap();
        let parses_before = RUSTDOC_VALUE_PARSES.load(Ordering::Relaxed);
        let first = cached_rustdoc_value_at_path(&path, first_text).unwrap();
        let repeat = cached_rustdoc_value_at_path(&path, first_text).unwrap();
        assert!(Arc::ptr_eq(&first, &repeat));
        assert_eq!(RUSTDOC_VALUE_PARSES.load(Ordering::Relaxed) - parses_before, 1);
        let changed = cached_rustdoc_value_at_path(&path, changed_text).unwrap();
        assert!(!Arc::ptr_eq(&first, &changed));
        assert_ne!(first, changed);
        assert_eq!(RUSTDOC_VALUE_PARSES.load(Ordering::Relaxed) - parses_before, 2);
        let repeat_first = cached_rustdoc_value_at_path(&path, first_text).unwrap();
        assert!(Arc::ptr_eq(&first, &repeat_first));
        let repeat_changed = cached_rustdoc_value(changed_text).unwrap();
        assert!(Arc::ptr_eq(&changed, &repeat_changed));
        assert_eq!(RUSTDOC_VALUE_PARSES.load(Ordering::Relaxed) - parses_before, 2);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn rustdoc_value_cache_at_path_promotes_content_entry_to_file_identity() {
        let path = std::env::temp_dir().join(format!(
            "rnx-docs-cache-{}-promote.json",
            std::process::id()
        ));
        let text = r#"{"index":{},"root":null,"paths":{},"external_crates":{},"crate":"rd_cache_promote"}"#;
        std::fs::write(&path, text).unwrap();
        let parses_before = RUSTDOC_VALUE_PARSES.load(Ordering::Relaxed);
        let by_content = cached_rustdoc_value(text).unwrap();
        let by_path = cached_rustdoc_value_at_path(&path, text).unwrap();
        assert!(Arc::ptr_eq(&by_content, &by_path));
        let by_file = rustdoc_value_cached_file(&path).unwrap();
        assert!(Arc::ptr_eq(&by_content, &by_file));
        assert_eq!(RUSTDOC_VALUE_PARSES.load(Ordering::Relaxed) - parses_before, 1);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn rustdoc_value_cache_file_read_hits_identity_and_reparses_after_rewrite() {
        let path = std::env::temp_dir().join(format!(
            "rnx-docs-cache-{}-file.json",
            std::process::id()
        ));
        let first_text = r#"{"index":{},"root":null,"paths":{},"external_crates":{},"crate":"rd_cache_file_a"}"#;
        let changed_text = r#"{"index":{},"root":null,"paths":{},"external_crates":{},"crate":"rd_cache_file_b"}"#;
        std::fs::write(&path, first_text).unwrap();
        let parses_before = RUSTDOC_VALUE_PARSES.load(Ordering::Relaxed);
        let first = rustdoc_value_cached_file(&path).unwrap();
        let repeat = rustdoc_value_cached_file(&path).unwrap();
        assert!(Arc::ptr_eq(&first, &repeat));
        assert_eq!(RUSTDOC_VALUE_PARSES.load(Ordering::Relaxed) - parses_before, 1);
        let before_key =
            rustdoc_file_key(&path, &std::fs::metadata(&path).unwrap()).unwrap();
        for _ in 0..100 {
            std::fs::write(&path, changed_text).unwrap();
            let now_key =
                rustdoc_file_key(&path, &std::fs::metadata(&path).unwrap()).unwrap();
            if now_key != before_key {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let changed = rustdoc_value_cached_file(&path).unwrap();
        assert!(!Arc::ptr_eq(&first, &changed));
        assert_ne!(first, changed);
        assert_eq!(RUSTDOC_VALUE_PARSES.load(Ordering::Relaxed) - parses_before, 2);
        let repeat_changed = rustdoc_value_cached_file(&path).unwrap();
        assert!(Arc::ptr_eq(&changed, &repeat_changed));
        let by_content = cached_rustdoc_value(changed_text).unwrap();
        assert!(Arc::ptr_eq(&changed, &by_content));
        assert_eq!(RUSTDOC_VALUE_PARSES.load(Ordering::Relaxed) - parses_before, 2);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn resolved_rustdoc_value_rewrites_external_and_local_paths_without_mutating_cache() {
        let text = r##"{
          "root": "0:0",
          "index": {
            "0:0": {"id": "0:0", "name": "probe", "visibility": "public", "attrs": [], "docs": "",
              "inner": {"module": {"items": ["0:1", "0:2"]}}},
            "0:1": {"id": "0:1", "name": "Local", "visibility": "public", "attrs": [], "docs": "",
              "inner": {"struct": {"generics": {"params": [], "where_predicates": []},
                "kind": {"plain": {"fields": [], "has_stripped_fields": false}}}}},
            "0:2": {"id": "0:2", "name": "make", "visibility": "public", "attrs": [], "docs": "",
              "inner": {"function": {"sig": {"inputs": [
                ["ext", {"resolved_path": {"path": "Thing", "id": "0:9",
                  "args": {"angle_bracketed": {"args": [], "constraints": []}}}}],
                ["local", {"resolved_path": {"path": "crate::Local", "id": "0:1",
                  "args": {"angle_bracketed": {"args": [], "constraints": []}}}}]
              ], "output": null}, "generics": {"params": [], "where_predicates": []}, "header": {}}}}
          },
          "paths": {
            "0:1": {"crate_id": 0, "kind": "struct", "path": ["probe", "Local"]},
            "0:9": {"crate_id": 7, "kind": "struct", "path": ["ext", "Thing"]}
          },
          "external_crates": {"7": {"name": "ext"}}
        }"##;
        let resolved_path_text = |root: &Value, param: &str| -> Option<String> {
            root.get("index")?.get("0:2")?.get("inner")?.get("function")?.get("sig")?.get("inputs")?
                .as_array()?
                .iter()
                .find(|input| input.as_array().and_then(|pair| pair.first()).and_then(Value::as_str) == Some(param))?
                .as_array()?
                .get(1)?
                .get("resolved_path")?
                .get("path")?
                .as_str()
                .map(str::to_string)
        };
        let cached = cached_rustdoc_value(text).unwrap();
        let (fully, _, _, _) = fully_resolved_value(&cached).unwrap();
        assert_eq!(resolved_path_text(&fully, "ext").as_deref(), Some("ext::Thing"));
        assert_eq!(resolved_path_text(&fully, "local").as_deref(), Some("Local"));
        let external = external_resolved_value(&cached);
        assert_eq!(resolved_path_text(&external, "ext").as_deref(), Some("ext::Thing"));
        assert_eq!(resolved_path_text(&external, "local").as_deref(), Some("crate::Local"));
        assert_eq!(resolved_path_text(&cached, "ext").as_deref(), Some("Thing"));
        assert_eq!(resolved_path_text(&cached, "local").as_deref(), Some("crate::Local"));
        let (repeated, _, _, _) = fully_resolved_value(&cached).unwrap();
        assert_eq!(repeated, fully);
        let items = parse_rustdoc_json(text).unwrap();
        let make = items.iter().find(|item| item.name == "make").unwrap();
        let sig = make.typed_signature.as_ref().unwrap();
        assert_eq!(sig.params[0].1, RnxTy::Named { path: vec!["ext".to_string(), "Thing".to_string()], args: Vec::new() });
        assert_eq!(sig.params[1].1, RnxTy::Named { path: vec!["Local".to_string()], args: Vec::new() });
    }

    #[test]
    fn owned_parse_reparses_without_mutating_cached_source() {
        let text = r##"{
          "root": "0:0",
          "index": {
            "0:0": {"id": "0:0", "name": "probe_owned", "visibility": "public", "attrs": [], "docs": "",
              "inner": {"module": {"items": ["0:1", "0:2"]}}},
            "0:1": {"id": "0:1", "name": "Local", "visibility": "public", "attrs": [], "docs": "",
              "inner": {"struct": {"generics": {"params": [], "where_predicates": []},
                "kind": {"plain": {"fields": [], "has_stripped_fields": false}}}}},
            "0:2": {"id": "0:2", "name": "make", "visibility": "public", "attrs": [], "docs": "",
              "inner": {"function": {"sig": {"inputs": [
                ["ext", {"resolved_path": {"path": "Thing", "id": "0:9",
                  "args": {"angle_bracketed": {"args": [], "constraints": []}}}}],
                ["local", {"resolved_path": {"path": "crate::Local", "id": "0:1",
                  "args": {"angle_bracketed": {"args": [], "constraints": []}}}}]
              ], "output": null}, "generics": {"params": [], "where_predicates": []}, "header": {}}}}
          },
          "paths": {
            "0:1": {"crate_id": 0, "kind": "struct", "path": ["probe_owned", "Local"]},
            "0:9": {"crate_id": 7, "kind": "struct", "path": ["ext", "Thing"]}
          },
          "external_crates": {"7": {"name": "ext"}}
        }"##;
        let param_path = |root: &Value, param: &str| -> Option<String> {
            root.get("index")?.get("0:2")?.get("inner")?.get("function")?.get("sig")?.get("inputs")?
                .as_array()?
                .iter()
                .find(|input| input.as_array().and_then(|pair| pair.first()).and_then(Value::as_str) == Some(param))?
                .as_array()?
                .get(1)?
                .get("resolved_path")?
                .get("path")?
                .as_str()
                .map(str::to_string)
        };
        let parses_before = RUSTDOC_VALUE_PARSES.load(Ordering::Relaxed);
        let first = parse_rustdoc_json(text).unwrap();
        let second = parse_rustdoc_json(text).unwrap();
        assert_eq!(first, second);
        assert_eq!(RUSTDOC_VALUE_PARSES.load(Ordering::Relaxed) - parses_before, 2);
        let make = first.iter().find(|item| item.name == "make").unwrap();
        let sig = make.typed_signature.as_ref().unwrap();
        assert_eq!(sig.params[0].1, RnxTy::Named { path: vec!["ext".to_string(), "Thing".to_string()], args: Vec::new() });
        assert_eq!(sig.params[1].1, RnxTy::Named { path: vec!["Local".to_string()], args: Vec::new() });
        let cached = cached_rustdoc_value(text).unwrap();
        assert_eq!(RUSTDOC_VALUE_PARSES.load(Ordering::Relaxed) - parses_before, 3);
        assert_eq!(param_path(&cached, "ext").as_deref(), Some("Thing"));
        assert_eq!(param_path(&cached, "local").as_deref(), Some("crate::Local"));
        let repeat_cached = cached_rustdoc_value(text).unwrap();
        assert!(Arc::ptr_eq(&cached, &repeat_cached));
        assert_eq!(RUSTDOC_VALUE_PARSES.load(Ordering::Relaxed) - parses_before, 3);
    }

    #[test]
    fn shared_cached_source_falls_back_without_mutation() {
        let text = r##"{
          "root": "0:0",
          "index": {
            "0:0": {"id": "0:0", "name": "probe_shared", "visibility": "public", "attrs": [], "docs": "",
              "inner": {"module": {"items": ["0:1", "0:2"]}}},
            "0:1": {"id": "0:1", "name": "Local", "visibility": "public", "attrs": [], "docs": "",
              "inner": {"struct": {"generics": {"params": [], "where_predicates": []},
                "kind": {"plain": {"fields": [], "has_stripped_fields": false}}}}},
            "0:2": {"id": "0:2", "name": "make", "visibility": "public", "attrs": [], "docs": "",
              "inner": {"function": {"sig": {"inputs": [
                ["ext", {"resolved_path": {"path": "Thing", "id": "0:9",
                  "args": {"angle_bracketed": {"args": [], "constraints": []}}}}],
                ["local", {"resolved_path": {"path": "crate::Local", "id": "0:1",
                  "args": {"angle_bracketed": {"args": [], "constraints": []}}}}]
              ], "output": null}, "generics": {"params": [], "where_predicates": []}, "header": {}}}}
          },
          "paths": {
            "0:1": {"crate_id": 0, "kind": "struct", "path": ["probe_shared", "Local"]},
            "0:9": {"crate_id": 7, "kind": "struct", "path": ["ext", "Thing"]}
          },
          "external_crates": {"7": {"name": "ext"}}
        }"##;
        let held = cached_rustdoc_value(text).unwrap();
        let held_extra = held.clone();
        let items = parse_rustdoc_json(text).unwrap();
        let make = items.iter().find(|item| item.name == "make").unwrap();
        let sig = make.typed_signature.as_ref().unwrap();
        assert_eq!(sig.params[0].1, RnxTy::Named { path: vec!["ext".to_string(), "Thing".to_string()], args: Vec::new() });
        assert_eq!(sig.params[1].1, RnxTy::Named { path: vec!["Local".to_string()], args: Vec::new() });
        let held_path = |param: &str| {
            held.get("index").unwrap().get("0:2").unwrap().get("inner").unwrap().get("function").unwrap()
                .get("sig").unwrap().get("inputs").unwrap().as_array().unwrap().iter()
                .find(|input| input.as_array().and_then(|pair| pair.first()).and_then(Value::as_str) == Some(param))
                .unwrap().as_array().unwrap().get(1).unwrap().get("resolved_path").unwrap()
                .get("path").unwrap().as_str().unwrap().to_string()
        };
        assert_eq!(held_path("ext"), "Thing");
        assert_eq!(held_path("local"), "crate::Local");
        assert!(Arc::ptr_eq(&held, &held_extra));
        assert_eq!(parse_type_param_defaults(text), parse_type_param_defaults(text));
    }

    #[test]
    fn resolved_slot_retains_only_one_variant() {
        let text = r##"{
          "root": "0:0",
          "index": {
            "0:0": {"id": "0:0", "name": "probe_slot", "visibility": "public", "attrs": [], "docs": "",
              "inner": {"module": {"items": ["0:1"]}}},
            "0:1": {"id": "0:1", "name": "Local", "visibility": "public", "attrs": [], "docs": "",
              "inner": {"struct": {"generics": {"params": [], "where_predicates": []},
                "kind": {"plain": {"fields": [], "has_stripped_fields": false}}}}}
          },
          "paths": {
            "0:1": {"crate_id": 0, "kind": "struct", "path": ["probe_slot", "Local"]},
            "0:9": {"crate_id": 7, "kind": "struct", "path": ["ext", "Thing"]}
          },
          "external_crates": {"7": {"name": "ext"}}
        }"##;
        let cached = cached_rustdoc_value(text).unwrap();
        let _fully = fully_resolved_value(&cached).unwrap();
        let _external = external_resolved_value(&cached);
        {
            let slot = lock_resolved_rustdoc_slot();
            let slot = slot.as_ref().unwrap();
            assert!(Arc::ptr_eq(&slot.source, &cached));
            assert!(slot.external.is_some() ^ slot.fully.is_some());
        }
        let _repeated = fully_resolved_value(&cached).unwrap();
        {
            let slot = lock_resolved_rustdoc_slot();
            let slot = slot.as_ref().unwrap();
            assert!(slot.external.is_none() && slot.fully.is_some());
        }
    }

    #[test]
    fn external_defaults_match_owned_and_shared_routes() {
        let text = r##"{
          "root": "0:0",
          "index": {
            "0:0": {"id": "0:0", "name": "probe_defaults", "visibility": "public", "attrs": [], "docs": "",
              "inner": {"module": {"items": ["0:1"]}}},
            "0:1": {"id": "0:1", "name": "Holder", "visibility": "public", "attrs": [], "docs": "",
              "inner": {"struct": {"generics": {"params": [
                {"name": "T", "kind": {"type": {"is_synthetic": false,
                  "default": {"resolved_path": {"path": "Thing", "id": "0:9",
                    "args": {"angle_bracketed": {"args": [], "constraints": []}}}}}}},
                {"name": "'a", "kind": {"lifetime": {}}}
              ], "where_predicates": []},
                "kind": {"plain": {"fields": [], "has_stripped_fields": false}}}}}
          },
          "paths": {
            "0:1": {"crate_id": 0, "kind": "struct", "path": ["probe_defaults", "Holder"]},
            "0:9": {"crate_id": 7, "kind": "struct", "path": ["ext", "Thing"]}
          },
          "external_crates": {"7": {"name": "ext"}}
        }"##;
        let owned_defaults = parse_type_param_defaults(text);
        assert_eq!(
            owned_defaults.get("Holder"),
            Some(&vec!["ext::Thing".to_string()])
        );
        let owned_by_item = type_param_defaults_by_item(text);
        assert_eq!(
            owned_by_item.get("Holder").and_then(|params| params.get("T")),
            Some(&RnxTy::Named { path: vec!["ext".to_string(), "Thing".to_string()], args: Vec::new() })
        );
        let held = cached_rustdoc_value(text).unwrap();
        let held_extra = held.clone();
        assert_eq!(parse_type_param_defaults(text), owned_defaults);
        assert_eq!(type_param_defaults_by_item(text), owned_by_item);
        assert!(Arc::ptr_eq(&held, &held_extra));
    }

    #[test]
    fn collect_impl_maps_merges_bindings_trait_impls_and_deref_targets() {
        let doc = serde_json::json!({
            "0:deref": {"inner": {"impl": {
                "trait": {"path": "std::ops::Deref", "id": "0:t"},
                "for": {"resolved_path": {"path": "Wrapper", "id": "0:w"}},
                "items": ["0:a"]
            }}},
            "0:a": {"name": "Target", "inner": {"assoc_type": {"type": {"primitive": "u32"}}}},
            "0:trait": {"inner": {"impl": {
                "trait": {"path": "mytrait::MyTrait", "id": "0:t2"},
                "for": {"resolved_path": {"path": "Wrapper", "id": "0:w"}},
                "items": ["0:b"]
            }}},
            "0:b": {"name": "Out", "inner": {"assoc_type": {"type": {"primitive": "bool"}}}},
            "0:prim": {"inner": {"impl": {
                "trait": {"path": "Clone", "id": "0:t3"},
                "for": {"primitive": "u32"},
                "items": []
            }}},
            "0:inherent": {"inner": {"impl": {
                "trait": null,
                "for": {"resolved_path": {"path": "Wrapper", "id": "0:w"}},
                "items": []
            }}}
        });
        let index = doc.as_object().unwrap();
        let (bindings, trait_impls, trait_assoc_impls, deref_targets) = collect_impl_maps(index);
        assert_eq!(bindings.get(&("0:w".to_string(), "MyTrait".to_string(), "Out".to_string())), Some(&RnxTy::Bool));
        assert_eq!(bindings.get(&("0:w".to_string(), "Deref".to_string(), "Target".to_string())), Some(&RnxTy::U32));
        assert_eq!(trait_assoc_impls.get(&("MyTrait".to_string(), "Wrapper".to_string(), "Out".to_string())).map(String::as_str), Some("Bool"));
        assert_eq!(deref_targets.get("Wrapper").map(|targets| targets.iter().map(String::as_str).collect::<Vec<_>>()), Some(vec!["U32"]));
        assert!(trait_impls.contains(&("Clone".to_string(), "u32".to_string())));
        assert!(trait_impls.contains(&("Deref".to_string(), "Wrapper".to_string())));
        assert!(!trait_impls.iter().any(|(name, _)| name.is_empty()));
    }

    #[test]
    fn default_impl_paths_match_relative_and_crate_qualified_types() {
        let defaults = BTreeSet::from([
            "format::context::Context".to_string(),
            "format::context::ContextImpl".to_string(),
            "Instance".to_string(),
        ]);
        assert!(default_impl_path_matches(
            "crate::ffmpeg::format::context::Context",
            &defaults
        ));
        assert!(default_impl_path_matches("crate::wgpu::Instance", &defaults));
        assert!(!default_impl_path_matches(
            "crate::ffmpeg::codec::context::Context",
            &defaults
        ));
        assert!(!default_impl_path_matches(
            "crate::vello::peniko::Color",
            &BTreeSet::from(["Color".to_string()])
        ));
        assert!(!default_impl_path_matches(
            "usvg::Path",
            &BTreeSet::from(["Path".to_string()])
        ));
        assert!(default_impl_path_matches(
            "crate::vello_cpu::kurbo::Affine",
            &BTreeSet::from(["kurbo::affine::Affine".to_string()])
        ));
        assert!(!default_impl_path_matches(
            "crate::ffmpeg::format::context::Context",
            &BTreeSet::from(["ffmpeg_next::codec::context::Context".to_string()])
        ));
    }

    #[test]
    fn drop_record_dedups_without_growing() {
        let mut dropped = Vec::new();
        drop_record(&mut dropped, "item", "reason");
        drop_record(&mut dropped, "item", "reason");
        drop_record(&mut dropped, "other", "reason");
        assert_eq!(dropped.len(), 2);
        assert_eq!(dropped[0].name, "item");
        assert_eq!(dropped[1].name, "other");
    }

    #[test]
    fn resolve_alias_bare_name_and_empty_map() {
        let mut aliases = BTreeMap::new();
        aliases.insert("Alias".to_string(), (Vec::new(), RnxTy::U32));
        let mut ty = RnxTy::Named { path: vec!["Alias".to_string()], args: Vec::new() };
        resolve_alias(&mut ty, &aliases);
        assert_eq!(ty, RnxTy::U32);
        let mut ty = RnxTy::Named { path: vec!["Alias".to_string()], args: Vec::new() };
        resolve_alias(&mut ty, &BTreeMap::new());
        assert_eq!(ty, RnxTy::Named { path: vec!["Alias".to_string()], args: Vec::new() });
    }
}

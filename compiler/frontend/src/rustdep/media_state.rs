use crate::rustdep::docs::{RnxTy, RustItem, TypeShape};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MediaBinding {
    OpaqueHandle,
    Value,
    QueueState,
    Callback,
}

#[derive(Clone, Debug, Default)]
pub struct MediaStateModel {
    bindings: BTreeMap<String, MediaBinding>,
}

impl MediaStateModel {
    pub fn from_items(items: &[RustItem]) -> Self {
        let mut bindings = BTreeMap::new();
        for item in items {
            let binding = classify_item(item);
            if let Some(binding) = binding {
                bindings.insert(item.name.clone(), binding);
            }
        }
        Self { bindings }
    }

    pub fn get(&self, name: &str) -> Option<MediaBinding> {
        self.bindings.get(name).copied()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &MediaBinding)> {
        self.bindings.iter()
    }
}

fn contains_name(ty: &RnxTy, names: &BTreeSet<&str>) -> bool {
    match ty {
        RnxTy::Named { path, args } => {
            path.iter().any(|part| names.contains(part.as_str()))
                || args.iter().any(|arg| contains_name(arg, names))
        }
        RnxTy::Ref { inner, .. }
        | RnxTy::Ptr { inner, .. }
        | RnxTy::Slice(inner)
        | RnxTy::Vec(inner)
        | RnxTy::Option(inner)
        | RnxTy::Future(inner)
        | RnxTy::Iterator(inner)
        | RnxTy::Array(inner, _) => contains_name(inner, names),
        RnxTy::Result(ok, err) => contains_name(ok, names) || contains_name(err, names),
        RnxTy::Tuple(items) => items.iter().any(|item| contains_name(item, names)),
        RnxTy::Callback { inputs, output, .. } => {
            inputs.iter().any(|ty| contains_name(ty, names))
                || output.as_ref().is_some_and(|ty| contains_name(ty, names))
        }
        RnxTy::ImplTrait { traits, target, .. } => traits.iter().flat_map(|b| b.args.iter()).any(|arg| contains_name(arg, names)) || contains_name(target, names),
        _ => false,
    }
}

fn classify_item(item: &RustItem) -> Option<MediaBinding> {
    const STATE_NAMES: &[&str] = &["Mutex", "Condvar", "VecDeque", "AtomicUsize", "AtomicBool", "RwLock"];
    const CALLBACK_NAMES: &[&str] = &["Fn", "FnMut", "FnOnce", "Callback"];

    if matches!(
        &item.shape,
        Some(TypeShape::Struct { all_public: false, .. })
    ) {
        return Some(MediaBinding::OpaqueHandle);
    }
    if let Some(TypeShape::Struct { fields, .. }) = &item.shape {
        let names: BTreeSet<&str> = STATE_NAMES.iter().copied().collect();
        if fields.iter().any(|(_, ty)| contains_name(ty, &names)) {
            return Some(MediaBinding::QueueState);
        }
        return Some(MediaBinding::Value);
    }
    if item.shape.is_some() {
        return Some(MediaBinding::Value);
    }
    if let Some(sig) = &item.typed_signature {
        let names: BTreeSet<&str> = CALLBACK_NAMES.iter().copied().collect();
        if sig.params.iter().any(|(_, ty)| contains_name(ty, &names))
            || sig.result.as_ref().is_some_and(|ty| contains_name(ty, &names))
        {
            return Some(MediaBinding::Callback);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rustdep::docs::FnSig;

    fn item(name: &str, shape: Option<TypeShape>, sig: Option<FnSig>) -> RustItem {
        RustItem {
            name: name.to_string(),
            typed_signature: sig,
            shape,
            path: Vec::new(),
            owner: None,
            impl_trait: None,
            kind: crate::rustdep::docs::RustItemKind::Struct,
            doc: String::new(),
            signature: None,
            is_generic: false,
            is_async: false,
            type_params: Vec::new(),
            fn_type_params: Vec::new(),
            generic_lifetimes: 0,
            impl_bounds: Vec::new(),
            callback_params: BTreeMap::new(),
            trait_bounds: BTreeMap::new(),
            trait_bound_args: BTreeMap::new(),
            trait_impls: std::sync::Arc::new(BTreeSet::new()),
            alias_target: None,
            owner_args: Vec::new(),
            rust_def_path: Vec::new(),
            ..Default::default()
        }
    }

    fn named(name: &str) -> RnxTy {
        RnxTy::Named { path: vec![name.to_string()], args: Vec::new() }
    }

    #[test]
    fn stripped_struct_is_an_opaque_handle() {
        let items = vec![item(
            "Stream",
            Some(TypeShape::Struct { type_params: Vec::new(), fields: Vec::new(), all_public: false }),
            None,
        )];
        let model = MediaStateModel::from_items(&items);
        assert_eq!(model.get("Stream"), Some(MediaBinding::OpaqueHandle));
    }

    #[test]
    fn thread_state_is_detected_from_field_types() {
        let items = vec![item(
            "Core",
            Some(TypeShape::Struct {
                type_params: Vec::new(),
                fields: vec![("queue".to_string(), named("VecDeque"))],
                all_public: true,
            }),
            None,
        )];
        let model = MediaStateModel::from_items(&items);
        assert_eq!(model.get("Core"), Some(MediaBinding::QueueState));
    }

    #[test]
    fn callback_signatures_are_detected() {
        let items = vec![item(
            "set_callback",
            None,
            Some(FnSig {
                params: vec![("callback".to_string(), named("FnMut"))],
                result: None,
            }),
        )];
        let model = MediaStateModel::from_items(&items);
        assert_eq!(model.get("set_callback"), Some(MediaBinding::Callback));
    }

    #[test]
    fn classification_is_deterministic() {
        let items = vec![
            item("B", Some(TypeShape::Struct { type_params: Vec::new(), fields: Vec::new(), all_public: true }), None),
            item("A", Some(TypeShape::Struct { type_params: Vec::new(), fields: Vec::new(), all_public: false }), None),
        ];
        let first: Vec<_> = MediaStateModel::from_items(&items).iter().map(|(name, _)| name.clone()).collect();
        let second: Vec<_> = MediaStateModel::from_items(&items).iter().map(|(name, _)| name.clone()).collect();
        assert_eq!(first, second);
        assert_eq!(first, vec!["A", "B"]);
    }
}

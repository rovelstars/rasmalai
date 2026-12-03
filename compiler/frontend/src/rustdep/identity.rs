use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TypeInstance {
    pub crate_name: String,
    pub path: Vec<String>,
    pub args: Vec<String>,
}

impl TypeInstance {
    pub fn new(crate_name: impl Into<String>, path: Vec<String>, args: Vec<String>) -> Self {
        Self { crate_name: crate_name.into(), path, args }
    }

    pub fn short_name(&self) -> &str {
        self.path.last().map(String::as_str).unwrap_or("")
    }

    pub fn key(&self) -> String {
        let path = self.path.join("::");
        if self.args.is_empty() {
            format!("{}::{}", self.crate_name, path)
        } else {
            format!("{}::{}<{}>", self.crate_name, path, self.args.join(", "))
        }
    }
}

#[derive(Clone, Debug)]
pub struct Registry<T> {
    exact: BTreeMap<TypeInstance, T>,
    by_short: BTreeMap<String, BTreeSet<TypeInstance>>,
}

impl<T> Default for Registry<T> {
    fn default() -> Self {
        Self { exact: BTreeMap::new(), by_short: BTreeMap::new() }
    }
}

impl<T> Registry<T> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, id: TypeInstance, value: T) {
        self.by_short
            .entry(id.short_name().to_string())
            .or_default()
            .insert(id.clone());
        self.exact.insert(id, value);
    }

    pub fn get_exact(&self, id: &TypeInstance) -> Option<&T> {
        self.exact.get(id)
    }

    pub fn get_short(&self, name: &str) -> Option<&T> {
        self.by_short
            .get(name)
            .and_then(|ids| ids.iter().next())
            .and_then(|id| self.exact.get(id))
    }

    pub fn ids_for(&self, name: &str) -> impl Iterator<Item = &TypeInstance> {
        self.by_short.get(name).into_iter().flatten()
    }

    pub fn len(&self) -> usize {
        self.exact.len()
    }

    pub fn is_empty(&self) -> bool {
        self.exact.is_empty()
    }

    pub fn values(&self) -> impl Iterator<Item = &T> {
        self.exact.values()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_short_name_from_different_paths_are_distinct() {
        let mut registry = Registry::new();
        let media = TypeInstance::new("ffmpeg", vec!["media".into(), "Type".into()], vec![]);
        let stereo = TypeInstance::new("ffmpeg", vec!["stereo3d".into(), "Type".into()], vec![]);
        registry.insert(media.clone(), 1);
        registry.insert(stereo.clone(), 2);
        assert_eq!(registry.len(), 2);
        assert_eq!(registry.get_exact(&media), Some(&1));
        assert_eq!(registry.get_exact(&stereo), Some(&2));
        assert_eq!(registry.get_short("Type"), Some(&1));
    }

    #[test]
    fn generic_arguments_are_part_of_the_identity() {
        let mut registry = Registry::new();
        let u32_instance = TypeInstance::new("taffy", vec!["Size".into()], vec!["u32".into()]);
        let f64_instance = TypeInstance::new("taffy", vec!["Size".into()], vec!["f64".into()]);
        registry.insert(u32_instance.clone(), 1);
        registry.insert(f64_instance.clone(), 2);
        assert_eq!(registry.get_exact(&u32_instance), Some(&1));
        assert_eq!(registry.get_exact(&f64_instance), Some(&2));
        assert_ne!(u32_instance.key(), f64_instance.key());
    }

    #[test]
    fn iteration_order_is_deterministic() {
        let mut registry = Registry::new();
        registry.insert(TypeInstance::new("b", vec!["B".into()], vec![]), 1);
        registry.insert(TypeInstance::new("a", vec!["A".into()], vec![]), 2);
        let first: Vec<i32> = registry.values().copied().collect();
        let second: Vec<i32> = registry.values().copied().collect();
        assert_eq!(first, second);
        assert_eq!(first, vec![2, 1]);
    }
}

// The module list is generated at build time by build.rs from the
// package directories under src/ (sorted, plus the net/http submodule),
// so it cannot drift from the packages on disk.
pub const MODULES: &[&str] = include!(concat!(env!("OUT_DIR"), "/modules.rs"));

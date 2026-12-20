#[cfg(test)]
#[path = "../../testkit/scratch.rs"]
mod scratch;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use sysroot::target::{Libc, Os, Target as TargetDescriptor};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetTriple(pub String);

#[derive(Clone, Debug)]
pub enum LinkInput {
    ObjectBytes(Vec<u8>),
    ObjectPath(PathBuf),
    ArchiveBytes(Vec<u8>),
    ArchiveRef(&'static [u8]),
    ArchiveRefKnown { bytes: &'static [u8], sha256: &'static str },
    ArchivePath(PathBuf),
    Lib(String),
}

#[derive(Debug)]
pub enum LinkError {
    UnsupportedTarget(String),
    NoLinker(String),
    Io(String),
    LinkFailed(String),
    Native(String),
    Unsupported(String),
    Pack(String),
}

impl std::fmt::Display for LinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LinkError::UnsupportedTarget(t) => write!(f, "linker: unsupported target `{t}`"),
            LinkError::NoLinker(m) => write!(f, "linker: {m}"),
            LinkError::Io(m) => write!(f, "linker io: {m}"),
            LinkError::LinkFailed(m) => write!(f, "link failed: {m}"),
            LinkError::Native(m) => write!(f, "linker: {m}"),
            LinkError::Unsupported(m) => write!(f, "unsupported object input: {m}"),
            LinkError::Pack(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for LinkError {}

pub mod core;
pub mod lto;
pub mod macho;
pub mod native;
pub mod pe;
pub mod plan;
pub mod selection;
pub mod target;
pub mod wasm;

pub fn host_target() -> Result<TargetDescriptor, sysroot::target::TargetError> {
    TargetDescriptor::host()
}

pub fn host_triple() -> TargetTriple {
    match host_target() {
        Ok(target) => TargetTriple(target.triple),
        Err(_) => TargetTriple(format!("{}-unknown-linux-gnu", std::env::consts::ARCH)),
    }
}

fn musl_cc_rejection(target: &TargetTriple) -> Option<LinkError> {
    if let Ok(descriptor) = TargetDescriptor::parse(&target.0)
        && descriptor.libc == Libc::Musl
    {
        return Some(LinkError::UnsupportedTarget(format!(
            "target `{}` needs the native static link (musl links fully static, no C driver); unset RNX_NATIVE_LINK=0",
            target.0
        )));
    }
    None
}

fn require_linux(target: &TargetTriple) -> Result<(), LinkError> {
    match TargetDescriptor::parse(&target.0) {
        Ok(descriptor) if descriptor.os == Os::Linux => Ok(()),
        _ => Err(LinkError::UnsupportedTarget(target.0.clone())),
    }
}

pub fn link_executable(
    inputs: &[LinkInput],
    output_path: &Path,
    target: &TargetTriple,
    release: bool,
) -> Result<(), LinkError> {
    link_executable_with_lib_dirs(inputs, output_path, target, release, &[])
}

pub fn link_executable_with_lib_dirs(
    inputs: &[LinkInput],
    output_path: &Path,
    target: &TargetTriple,
    release: bool,
    lib_dirs: &[PathBuf],
) -> Result<(), LinkError> {
    if let Some(err) = musl_cc_rejection(target) {
        return Err(err);
    }
    require_linux(target)?;
    let dir = std::env::temp_dir().join(format!("rnx-link-{}-{}", std::process::id(), output_name(output_path)));
    std::fs::create_dir_all(&dir).map_err(|e| LinkError::Io(e.to_string()))?;
    let staged = stage_inputs(inputs, &dir)?;
    let first = pick_driver(target)?;
    let result = run_cc_link(&first, |choice| {
        let mut cmd = Command::new(&choice.driver);
        for arg in &choice.prefix_args {
            cmd.arg(arg);
        }
        cmd.arg("-Wl,--allow-multiple-definition");
        if release {
            cmd.arg("-Wl,--gc-sections");
            cmd.arg("-s");
        }
        for dir in lib_dirs {
            cmd.arg(format!("-L{}", dir.display()));
        }
        let (objects, libs) = link_argument_order(&staged);
        for s in objects {
            cmd.arg(s);
        }
        for s in libs {
            cmd.arg(s);
        }
        for lib in ["gcc_s", "pthread", "dl", "m", "c"] {
            cmd.arg(format!("-l{lib}"));
        }
        cmd.arg("-o").arg(output_path);
        cmd
    });
    let _ = std::fs::remove_dir_all(&dir);
    result
}

/// Dynamic-link parameters for dev-mode builds: link the user object
/// against an on-disk `libruntime_native.so` instead of the embedded
/// static archive, so `ld` skips archive extraction and relocation
/// parsing entirely. Release builds never use this path.
#[derive(Clone, Debug)]
pub struct DynLink {
    pub lib_dir: PathBuf,
    pub lib_dirs: Vec<PathBuf>,
    pub libs: Vec<String>,
}

/// Locate a directory holding `libruntime_native.so`: `$RNX_RUNTIME_DIR`,
/// the `rnx` binary's own directory, or its parent's directory (covers
/// test binaries under `target/<profile>/deps/`). `None` means dev falls
/// back to the static link.
pub fn find_shared_runtime_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("RNX_RUNTIME_DIR") {
        let p = PathBuf::from(dir);
        if p.join("libruntime_native.so").exists() {
            return Some(p);
        }
    }
    let exe = std::env::current_exe().ok()?;
    let exe_dir = exe.parent()?;
    let mut cands = vec![exe_dir.to_path_buf()];
    if exe_dir.file_name().map(|n| n == "deps").unwrap_or(false) {
        if let Some(p) = exe_dir.parent() {
            cands.push(p.to_path_buf());
        }
    }
    cands
        .into_iter()
        .find(|d| d.join("libruntime_native.so").exists())
}

pub fn link_executable_dynamic(
    objects: &[LinkInput],
    output_path: &Path,
    target: &TargetTriple,
    dyn_link: &DynLink,
) -> Result<(), LinkError> {
    if let Some(err) = musl_cc_rejection(target) {
        return Err(err);
    }
    require_linux(target)?;
    let dir = std::env::temp_dir().join(format!("rnx-link-{}-{}", std::process::id(), output_name(output_path)));
    std::fs::create_dir_all(&dir).map_err(|e| LinkError::Io(e.to_string()))?;
    let staged = stage_inputs(objects, &dir)?;
    let first = pick_driver(target)?;
    let result = run_cc_link(&first, |choice| {
        let mut cmd = Command::new(&choice.driver);
        for arg in &choice.prefix_args {
            cmd.arg(arg);
        }
        cmd.arg("-O0");
        cmd.arg("-Wl,--build-id=none");
        for s in &staged {
            cmd.arg(s);
        }
        cmd.arg(format!("-L{}", dyn_link.lib_dir.display()));
        for dir in &dyn_link.lib_dirs {
            cmd.arg(format!("-L{}", dir.display()));
        }
        for lib in &dyn_link.libs {
            cmd.arg(format!("-l{lib}"));
        }
        let mut runpath = vec![dyn_link.lib_dir.display().to_string()];
        runpath.extend(dyn_link.lib_dirs.iter().map(|d| d.display().to_string()));
        cmd.arg(format!("-Wl,-rpath,{}", runpath.join(":")));
        for lib in ["pthread", "dl", "m", "c"] {
            cmd.arg(format!("-l{lib}"));
        }
        cmd.arg("-o").arg(output_path);
        cmd
    });
    let _ = std::fs::remove_dir_all(&dir);
    result
}

pub fn bundle_static_library(
    user_object: &[u8],
    runtime_archive: &[u8],
    output_path: &Path,
) -> Result<(), LinkError> {
    bundle_static_library_with_seeds(user_object, runtime_archive, output_path, &[])
}

pub fn bundle_static_library_with_seeds(
    user_object: &[u8],
    runtime_archive: &[u8],
    output_path: &Path,
    seeds: &[&str],
) -> Result<(), LinkError> {
    let archive = crate::core::archive::Archive::parse(runtime_archive, "runtime archive")?;
    let mut order: Vec<usize> = (0..archive.member_count()).collect();
    order.sort_by(|&a, &b| {
        archive
            .member_name(a)
            .cmp(archive.member_name(b))
            .then(a.cmp(&b))
    });
    let user = object_symbol_sets(user_object, "user.o")?;
    let mut members: Vec<ObjectSymbolSets> = Vec::with_capacity(order.len());
    for &idx in &order {
        members.push(object_symbol_sets(
            archive.member_bytes(idx)?,
            archive.member_name(idx),
        )?);
    }
    let user_defined: BTreeSet<String> = user.defined.iter().cloned().collect();
    let pulled = select_runtime_members(&user_defined, &user.undefined_strong, seeds, &members);
    let mut entries: Vec<(String, &[u8])> = vec![("user.o".to_string(), user_object)];
    for (pos, &idx) in order.iter().enumerate() {
        // An empty closure proves nothing about direct consumer references
        // to runtime symbols, which are invisible in the user object; keep
        // the full archive rather than emit a library with no runtime.
        if pulled.is_empty() || pulled.contains(&pos) {
            entries.push((
                archive.member_name(idx).to_string(),
                archive.member_bytes(idx)?,
            ));
        }
    }
    let bytes = write_deterministic_archive(&entries)?;
    std::fs::write(output_path, &bytes).map_err(|e| LinkError::Io(e.to_string()))
}

struct ObjectSymbolSets {
    provides: Vec<String>,
    defined: Vec<String>,
    undefined_strong: Vec<String>,
}

fn object_symbol_sets(bytes: &[u8], label: &str) -> Result<ObjectSymbolSets, LinkError> {
    use crate::core::obj::{Object, SHN_COMMON, SHN_UNDEF, STB_GLOBAL, STB_WEAK, STT_FILE};
    let obj = Object::parse(bytes, label)?;
    let mut sets = ObjectSymbolSets {
        provides: Vec::new(),
        defined: Vec::new(),
        undefined_strong: Vec::new(),
    };
    for (i, sym) in obj.symbols.iter().enumerate() {
        if sym.bind != STB_GLOBAL && sym.bind != STB_WEAK {
            continue;
        }
        if sym.kind == STT_FILE {
            continue;
        }
        let name = obj.symbol_name(i)?.to_string();
        if name.is_empty() {
            continue;
        }
        if sym.shndx == SHN_UNDEF {
            if sym.bind == STB_GLOBAL {
                sets.undefined_strong.push(name);
            }
        } else if sym.shndx == SHN_COMMON {
            if sym.bind == STB_GLOBAL {
                sets.defined.push(name);
            }
        } else {
            sets.provides.push(name.clone());
            sets.defined.push(name);
        }
    }
    Ok(sets)
}

fn select_runtime_members(
    user_defined: &BTreeSet<String>,
    user_undefined_strong: &[String],
    seeds: &[&str],
    members: &[ObjectSymbolSets],
) -> BTreeSet<usize> {
    let mut providers: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (pos, member) in members.iter().enumerate() {
        for name in &member.provides {
            providers.entry(&**name).or_default().push(pos);
        }
    }
    let mut defined: BTreeSet<String> = user_defined.clone();
    let mut pending: BTreeSet<String> = BTreeSet::new();
    for name in seeds.iter().copied().chain(user_undefined_strong.iter().map(String::as_str)) {
        if !defined.contains(name) {
            pending.insert(name.to_string());
        }
    }
    let mut pulled: BTreeSet<usize> = BTreeSet::new();
    while let Some(name) = pending.iter().next().cloned() {
        pending.remove(&name);
        if defined.contains(&name) {
            continue;
        }
        let provider = providers
            .get(name.as_str())
            .and_then(|candidates| candidates.iter().copied().find(|pos| !pulled.contains(pos)));
        let Some(pos) = provider else {
            continue;
        };
        pulled.insert(pos);
        for defined_name in &members[pos].defined {
            defined.insert(defined_name.clone());
            pending.remove(defined_name);
        }
        for undefined_name in &members[pos].undefined_strong {
            if !defined.contains(undefined_name) {
                pending.insert(undefined_name.clone());
            }
        }
    }
    pulled
}

fn archive_header(name_field: &str, size: usize, out: &mut Vec<u8>) {
    let field = |text: &str, width: usize, out: &mut Vec<u8>| {
        out.extend_from_slice(text.as_bytes());
        for _ in text.len()..width {
            out.push(b' ');
        }
    };
    field(name_field, 16, out);
    field("0", 12, out);
    field("0", 6, out);
    field("0", 6, out);
    field("100644", 8, out);
    field(&size.to_string(), 10, out);
    out.extend_from_slice(b"`\n");
}

fn write_deterministic_archive(entries: &[(String, &[u8])]) -> Result<Vec<u8>, LinkError> {
    let mut symbols: Vec<Vec<String>> = Vec::with_capacity(entries.len());
    for (name, bytes) in entries {
        symbols.push(crate::native::member_symbols(bytes, name)?);
    }
    let mut strtab: Vec<u8> = Vec::new();
    let mut name_fields: Vec<String> = Vec::with_capacity(entries.len());
    for (name, _) in entries {
        if name.len() <= 15 && !name.contains(' ') {
            name_fields.push(format!("{name}/"));
        } else {
            let offset = strtab.len();
            strtab.extend_from_slice(name.as_bytes());
            strtab.extend_from_slice(b"/\n");
            name_fields.push(format!("/{offset}"));
        }
    }
    let mut index_entries: Vec<(String, usize)> = Vec::new();
    for (idx, syms) in symbols.iter().enumerate() {
        for sym in syms {
            index_entries.push((sym.clone(), idx));
        }
    }
    index_entries.sort();
    let index_size = 4 + index_entries.len() * 4 + index_entries.iter().map(|(s, _)| s.len() + 1).sum::<usize>();
    let member_size = |size: usize| 60 + size + (size & 1);
    let mut offsets: Vec<usize> = Vec::with_capacity(entries.len());
    let mut pos = 8 + member_size(index_size);
    if !strtab.is_empty() {
        pos += member_size(strtab.len());
    }
    for (_, bytes) in entries {
        offsets.push(pos);
        pos += member_size(bytes.len());
    }
    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(b"!<arch>\n");
    archive_header("/", index_size, &mut out);
    out.extend_from_slice(&(index_entries.len() as u32).to_be_bytes());
    for (_, idx) in &index_entries {
        out.extend_from_slice(&(offsets[*idx] as u32).to_be_bytes());
    }
    for (sym, _) in &index_entries {
        out.extend_from_slice(sym.as_bytes());
        out.push(0);
    }
    if index_size & 1 == 1 {
        out.push(b'\n');
    }
    if !strtab.is_empty() {
        archive_header("//", strtab.len(), &mut out);
        out.extend_from_slice(&strtab);
        if strtab.len() & 1 == 1 {
            out.push(b'\n');
        }
    }
    for ((_, bytes), name_field) in entries.iter().zip(&name_fields) {
        archive_header(name_field, bytes.len(), &mut out);
        out.extend_from_slice(bytes);
        if bytes.len() & 1 == 1 {
            out.push(b'\n');
        }
    }
    Ok(out)
}

fn output_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "a.out".to_string())
}

fn pick_driver(target: &TargetTriple) -> Result<selection::DriverChoice, LinkError> {
    let target_os = TargetDescriptor::parse(&target.0)
        .map(|descriptor| descriptor.os.as_str())
        .unwrap_or(std::env::consts::OS);
    let explicit = selection::linker_override();
    let env = std::env::var("RNX_LINKER").ok();
    let config = selection::config_linker_value();
    selection::resolve_driver(
        explicit.as_deref(),
        env.as_deref(),
        config.as_deref(),
        target_os,
        &|name: &str| selection::has_program(name),
        &|| {
            crate::lto::find_rust_lld()
                .ok()
                .and_then(|path| path.parent().map(Path::to_path_buf))
        },
    )
}

enum AttemptError {
    Spawn(std::io::Error),
    Failed(String),
}

fn attempt_link<F>(choice: &selection::DriverChoice, make: &mut F) -> Result<(), AttemptError>
where
    F: FnMut(&selection::DriverChoice) -> Command,
{
    match make(choice).output() {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => Err(AttemptError::Failed(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        )),
        Err(e) => Err(AttemptError::Spawn(e)),
    }
}

fn attempt_error(error: AttemptError) -> LinkError {
    match error {
        AttemptError::Spawn(e) => LinkError::Io(e.to_string()),
        AttemptError::Failed(stderr) => LinkError::LinkFailed(stderr),
    }
}

fn run_cc_link<F>(first: &selection::DriverChoice, mut make: F) -> Result<(), LinkError>
where
    F: FnMut(&selection::DriverChoice) -> Command,
{
    for warning in &first.warnings {
        eprintln!("warning: {warning}");
    }
    let retryable = first.effective != selection::LinkerKind::System;
    match attempt_link(first, &mut make) {
        Ok(()) => Ok(()),
        Err(AttemptError::Spawn(e))
            if retryable && e.kind() == std::io::ErrorKind::NotFound =>
        {
            eprintln!(
                "warning: linker `{}` via {} could not be run; retrying with the system linker",
                first.effective.label(),
                first.driver
            );
            attempt_link(&first.system_fallback(), &mut make).map_err(attempt_error)
        }
        Err(AttemptError::Failed(stderr))
            if retryable && selection::is_linker_flag_rejection(&stderr) =>
        {
            eprintln!(
                "warning: linker `{}` rejected the link; retrying with the system linker",
                first.effective.label()
            );
            attempt_link(&first.system_fallback(), &mut make).map_err(attempt_error)
        }
        Err(error) => Err(attempt_error(error)),
    }
}

fn link_argument_order(staged: &[PathBuf]) -> (Vec<&PathBuf>, Vec<&PathBuf>) {
    let objects = staged.iter().filter(|s| !s.to_string_lossy().starts_with("-l")).collect();
    let libs = staged.iter().filter(|s| s.to_string_lossy().starts_with("-l")).collect();
    (objects, libs)
}

fn stage_inputs(inputs: &[LinkInput], dir: &Path) -> Result<Vec<PathBuf>, LinkError> {
    let mut out = Vec::with_capacity(inputs.len());
    for (i, input) in inputs.iter().enumerate() {
        match input {
            LinkInput::ObjectBytes(b) => {
                let p = dir.join(format!("mod{i}.o"));
                std::fs::write(&p, b).map_err(|e| LinkError::Io(e.to_string()))?;
                out.push(p);
            }
            LinkInput::ObjectPath(p) => out.push(p.clone()),
            LinkInput::ArchiveBytes(b) => {
                let p = dir.join(format!("lib{i}.a"));
                std::fs::write(&p, b).map_err(|e| LinkError::Io(e.to_string()))?;
                out.push(p);
            }
            LinkInput::ArchiveRef(b) => {
                let p = dir.join(format!("lib{i}.a"));
                std::fs::write(&p, b).map_err(|e| LinkError::Io(e.to_string()))?;
                out.push(p);
            }
            LinkInput::ArchiveRefKnown { bytes, .. } => {
                let p = dir.join(format!("lib{i}.a"));
                std::fs::write(&p, bytes).map_err(|e| LinkError::Io(e.to_string()))?;
                out.push(p);
            }
            LinkInput::ArchivePath(p) => out.push(p.clone()),
            LinkInput::Lib(name) => {
                out.push(PathBuf::from(format!("-l{name}")));
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::{ObjectSymbolSets, link_argument_order, select_runtime_members};
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    fn member(provides: &[&str], undefined_strong: &[&str]) -> ObjectSymbolSets {
        let provides: Vec<String> = provides.iter().map(|s| s.to_string()).collect();
        ObjectSymbolSets {
            provides: provides.clone(),
            defined: provides,
            undefined_strong: undefined_strong.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn names(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn select_runtime_members_follows_transitive_undefineds() {
        let members = vec![
            member(&["b_fn"], &["c_fn", "libc_fn"]),
            member(&["c_fn"], &["d_fn"]),
            member(&["d_fn"], &[]),
            member(&["unused_fn"], &[]),
            member(&["seed_fn"], &["b_fn"]),
        ];
        let user_defined: BTreeSet<String> = names(&["user_fn"]).into_iter().collect();
        let pulled = select_runtime_members(
            &user_defined,
            &names(&["b_fn", "absent_fn"]),
            &[],
            &members,
        );
        let want: BTreeSet<usize> = [0, 1, 2].into_iter().collect();
        assert_eq!(pulled, want);

        let pulled = select_runtime_members(&user_defined, &names(&["absent_fn"]), &["seed_fn"], &members);
        let want: BTreeSet<usize> = [0, 1, 2, 4].into_iter().collect();
        assert_eq!(pulled, want);
    }

    #[test]
    fn select_runtime_members_respects_user_definitions() {
        let members = vec![
            member(&["b_fn"], &["c_fn"]),
            member(&["c_fn"], &["d_fn"]),
            member(&["d_fn"], &[]),
        ];
        let user_defined: BTreeSet<String> = names(&["c_fn"]).into_iter().collect();
        let pulled = select_runtime_members(&user_defined, &names(&["b_fn"]), &[], &members);
        let want: BTreeSet<usize> = [0].into_iter().collect();
        assert_eq!(pulled, want);
        assert!(select_runtime_members(&user_defined, &names(&["c_fn"]), &[], &members).is_empty());
    }

    #[test]
    fn native_link_places_libraries_after_archives() {
        let staged: Vec<PathBuf> = [
            "/tmp/mod0.o",
            "/tmp/lib1.a",
            "-lfontconfig",
            "/tmp/lib2.a",
            "-lasound",
        ]
        .iter()
        .map(PathBuf::from)
        .collect();
        let (objects, libs) = link_argument_order(&staged);
        assert_eq!(
            objects.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>(),
            vec!["/tmp/mod0.o", "/tmp/lib1.a", "/tmp/lib2.a"]
        );
        assert_eq!(
            libs.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>(),
            vec!["-lfontconfig", "-lasound"]
        );
    }
}

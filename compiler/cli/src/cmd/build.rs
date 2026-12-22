use super::*;
use sysroot::target::{Arch as TargetArch, Libc as TargetLibc, Os as TargetOs};

fn runtime_archive_input(
    resolved: &ResolvedRuntime,
    trampoline_runtime: &Option<Vec<u8>>,
) -> linker::LinkInput {
    match trampoline_runtime {
        Some(bytes) => linker::LinkInput::ArchiveBytes(bytes.clone()),
        None => resolved.archive_input(),
    }
}

fn runtime_external_input(
    resolved: &ResolvedRuntime,
    trampoline_runtime: &Option<Vec<u8>>,
) -> linker::LinkInput {
    match trampoline_runtime {
        Some(bytes) => linker::LinkInput::ArchiveBytes(bytes.clone()),
        None => resolved.external_input(),
    }
}

fn profile_name(release: bool) -> &'static str {
    if release { "release" } else { "debug" }
}

fn print_mesh_summary(summary: &Option<String>) {
    if let Some(line) = summary {
        eprintln!("{line}");
    }
}

fn build_key(
    input: &str,
    root: &std::path::Path,
    entry: &str,
    release: bool,
    opt_level: u8,
    target_triple: Option<&str>,
    debug: bool,
    _jobs: usize,
    _memory_cap: u64,
    prefer: frontend::native::NativePrefer,
    bundled: &[std::path::PathBuf],
    pack_digest: Option<&str>,
    runtime_sha256: &str,
    runtime_abi: u32,
    bench_harness: Option<&str>,
    cpu_versions: &str,
    trampoline_archive: bool,
) -> String {
    // Path-dep manifests and path-dep src trees (src/**/*.rnx, skipping
    // target/, .git/, .rnx-cache/) feed the fingerprint. Files outside a
    // path dep's src/ tree or without the .rnx extension are still ignored.
    let manifest = frontend::project::load_manifest(root)
        .ok()
        .flatten()
        .and_then(|m| m.project);
    let mut owned: Vec<Vec<u8>> = Vec::new();
    owned.push(std::fs::read(input).unwrap_or_default());
    owned.push(std::fs::read(root.join(frontend::project::MANIFEST_FILE)).unwrap_or_default());
    owned.push(std::fs::read(root.join("Project.deplock")).unwrap_or_default());
    owned.push(frontend::cache::hash_src_tree(root));
    if let Some(filter) = bench_harness {
        owned.push(b"bench-harness".to_vec());
        owned.push(filter.as_bytes().to_vec());
    }
    owned.push(b"cpu-versions".to_vec());
    owned.push(cpu_versions.as_bytes().to_vec());
    if trampoline_archive {
        owned.push(b"trampoline-archive".to_vec());
        owned.push(
            cli::host_exec::embedded_source(super::trampoline::SOURCE_REL)
                .unwrap_or_default()
                .as_bytes()
                .to_vec(),
        );
        owned.push(
            cli::host_exec::embedded_source(super::trampoline::STAGEB_SOURCE_REL)
                .unwrap_or_default()
                .as_bytes()
                .to_vec(),
        );
        owned.push(
            cli::host_exec::embedded_source(super::trampoline::LOWERING_SOURCE_REL)
                .unwrap_or_default()
                .as_bytes()
                .to_vec(),
        );
    }
    if let Some(cfg) = &manifest {
        for (name, target) in &cfg.entries.bins {
            owned.push(name.as_bytes().to_vec());
            owned.push(std::fs::read(root.join(target)).unwrap_or_default());
        }
        if let Some(lib) = cfg.entries.lib.as_deref() {
            owned.push(lib.as_bytes().to_vec());
            owned.push(std::fs::read(root.join(lib)).unwrap_or_default());
        }
        if let Some(cabi) = cfg.entries.cabi.as_deref() {
            owned.push(cabi.as_bytes().to_vec());
            owned.push(std::fs::read(root.join(cabi)).unwrap_or_default());
        }
        for (name, spec) in &cfg.dependencies {
            let path = match spec {
                frontend::project::DependencySpec::Path { path, .. } => Some(path.clone()),
                frontend::project::DependencySpec::Alias { .. } => {
                    let scope = frontend::project::find_workspace_root(root)
                        .unwrap_or_else(|| root.to_path_buf());
                    match frontend::modules::resolve_alias_spec(
                        &scope,
                        cfg,
                        name,
                        &mut Vec::new(),
                    ) {
                        Ok((_, frontend::project::DependencySpec::Path { path, .. })) => {
                            Some(path)
                        }
                        _ => None,
                    }
                }
                _ => None,
            };
            if let Some(path) = path {
                owned.push(name.as_bytes().to_vec());
                let dep_root = root.join(path);
                owned.push(
                    std::fs::read(dep_root.join(frontend::project::MANIFEST_FILE))
                        .unwrap_or_default(),
                );
                owned.push(frontend::cache::hash_src_tree(&dep_root));
            }
        }
    }
    owned.push(entry.as_bytes().to_vec());
    owned.push(format!("prefer={prefer:?}").into_bytes());
    owned.push(
        format!("resolved={}", frontend::cache::output_config_fingerprint()).into_bytes(),
    );
    let mut bundled: Vec<&std::path::PathBuf> = bundled.iter().collect();
    bundled.sort();
    for path in bundled {
        owned.push(frontend::cache::key_rel_path(root, path).into_bytes());
        owned.push(std::fs::read(path).unwrap_or_default());
    }
    if let Ok(vendor) = std::env::var("RNX_VENDOR_DIR") {
        if !vendor.is_empty() {
            let vendor_root = std::path::Path::new(&vendor);
            owned.push(frontend::cache::hash_src_tree(vendor_root));
        }
    }
    owned.push(sysroot::Sysroot::discover(None).identity().into_bytes());
    if let Some(digest) = pack_digest {
        owned.push(format!("target-pack={digest}").into_bytes());
    }
    owned.push(format!("runtime-sha256={runtime_sha256}").into_bytes());
    owned.push(format!("runtime-abi={runtime_abi}").into_bytes());
    let host = linker::host_triple().0;
    owned.extend(frontend::cache::toolchain_parts(
        release,
        opt_level,
        target_triple,
        &host,
        debug,
        env!("CARGO_PKG_VERSION"),
        cli::runtime_archive_hash(),
        llvm::LLVM_VERSION,
    ));
    let parts: Vec<&[u8]> = owned.iter().map(|b| b.as_slice()).collect();
    frontend::cache::fingerprint_hex(&parts)
}

fn fingerprint_inputs_path(stamp: &std::path::Path) -> std::path::PathBuf {
    let stem = stamp
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let name = match stem.strip_suffix(".fingerprint") {
        Some(base) => format!("{base}.fingerprint-inputs"),
        None => format!("{stem}.fingerprint-inputs"),
    };
    match stamp.parent() {
        Some(parent) => parent.join(name),
        None => std::path::PathBuf::from(name),
    }
}

fn read_fingerprint_inputs(path: &std::path::Path) -> Option<(String, Vec<std::path::PathBuf>)> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut lines = text.lines();
    if lines.next()? != "rnx-fingerprint-inputs v1" {
        return None;
    }
    let key = lines.next()?.strip_prefix("key=")?.to_string();
    if key.is_empty() || key.chars().any(|c| c.is_whitespace()) {
        return None;
    }
    let mut bundled = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        bundled.push(std::path::PathBuf::from(line.strip_prefix("bundled=")?));
    }
    Some((key, bundled))
}

fn write_fingerprint_inputs(
    path: &std::path::Path,
    key: &str,
    bundled: &[std::path::PathBuf],
) -> bool {
    if bundled
        .iter()
        .any(|p| p.to_string_lossy().chars().any(|c| c == '\n' || c == '\r'))
    {
        return false;
    }
    let mut text = String::from("rnx-fingerprint-inputs v1\n");
    text.push_str(&format!("key={key}\n"));
    for item in bundled {
        text.push_str(&format!("bundled={}\n", item.display()));
    }
    std::fs::write(path, text).is_ok()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SealMode {
    Off,
    Shadow,
    Enforce,
}

fn seal_mode_from(value: Option<&str>) -> SealMode {
    match value {
        None => SealMode::Enforce,
        Some(raw) => match raw.trim().to_ascii_lowercase().as_str() {
            "off" | "0" | "false" => SealMode::Off,
            "shadow" => SealMode::Shadow,
            "enforce" | "1" | "true" => SealMode::Enforce,
            _ => SealMode::Off,
        },
    }
}

fn seal_mode() -> SealMode {
    seal_mode_from(std::env::var("RNX_NOOP_SEAL").ok().as_deref())
}

type SealStat = (u64, u64, u64, u64, u64, u64, u64);

fn seal_time_parts(t: std::time::SystemTime) -> (u64, u64) {
    t.duration_since(std::time::SystemTime::UNIX_EPOCH)
        .map(|d| (d.as_secs(), u64::from(d.subsec_nanos())))
        .unwrap_or((0, 0))
}

fn seal_stat_of(path: &std::path::Path) -> Option<SealStat> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() {
        return None;
    }
    let (mtime_s, mtime_ns) = seal_time_parts(meta.modified().ok()?);
    #[cfg(unix)]
    let (ctime_s, ctime_ns, ino, dev) = {
        use std::os::unix::fs::MetadataExt;
        (
            meta.ctime().max(0) as u64,
            meta.ctime_nsec().max(0) as u64,
            meta.ino(),
            meta.dev(),
        )
    };
    #[cfg(not(unix))]
    let (ctime_s, ctime_ns, ino, dev) = (mtime_s, mtime_ns, 0u64, 0u64);
    Some((meta.len(), mtime_s, mtime_ns, ctime_s, ctime_ns, ino, dev))
}

fn seal_stat_csv(s: &SealStat) -> String {
    format!("{},{},{},{},{},{},{}", s.0, s.1, s.2, s.3, s.4, s.5, s.6)
}

fn seal_path_for(out_path: &std::path::Path) -> std::path::PathBuf {
    let stem = out_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    out_path.with_file_name(format!("{stem}.noop-seal"))
}

#[derive(Clone, Debug)]
struct SealFile {
    label: String,
    path: std::path::PathBuf,
    stat: SealStat,
}

#[derive(Clone, Debug)]
struct SealTree {
    label: String,
    all_files: bool,
    root: std::path::PathBuf,
}

#[derive(Clone, Debug)]
struct SealData {
    settled: u32,
    key: String,
    scalars: Vec<(String, String)>,
    files: Vec<SealFile>,
    trees: Vec<SealTree>,
    absent: Vec<std::path::PathBuf>,
    pack_digest: Option<String>,
    pack_path: Option<std::path::PathBuf>,
    runtime_sha: String,
    runtime_abi: u32,
}

fn seal_value_clean(value: &str) -> bool {
    !value.chars().any(|c| c == '\t' || c == '\n' || c == '\r')
}

fn seal_serialize(data: &SealData) -> Option<String> {
    if !seal_value_clean(&data.key) {
        return None;
    }
    let mut text = String::from("rnx-noop-seal v1\n");
    text.push_str(&format!("settled={}\n", data.settled));
    text.push_str(&format!("key={}\n", data.key));
    text.push_str(&format!(
        "pack_digest={}\n",
        data.pack_digest.as_deref().unwrap_or("-")
    ));
    text.push_str(&format!(
        "pack_path={}\n",
        data.pack_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "-".to_string())
    ));
    text.push_str(&format!("runtime={}/{}\n", data.runtime_sha, data.runtime_abi));
    for (name, value) in &data.scalars {
        if !seal_value_clean(name) || !seal_value_clean(value) {
            return None;
        }
        text.push_str(&format!("scalar.{name}={value}\n"));
    }
    for tree in &data.trees {
        let root = tree.root.display().to_string();
        if !seal_value_clean(&tree.label) || !seal_value_clean(&root) {
            return None;
        }
        text.push_str(&format!(
            "tree.{}\t{}\t{}\n",
            tree.label,
            if tree.all_files { "all" } else { "rnx" },
            root
        ));
    }
    for path in &data.absent {
        let text_path = path.display().to_string();
        if !seal_value_clean(&text_path) {
            return None;
        }
        text.push_str(&format!("absent={text_path}\n"));
    }
    for file in &data.files {
        let path = file.path.display().to_string();
        if !seal_value_clean(&file.label) || !seal_value_clean(&path) {
            return None;
        }
        text.push_str(&format!(
            "f\t{}\t{}\t{}\n",
            file.label,
            path,
            seal_stat_csv(&file.stat)
        ));
    }
    Some(text)
}

fn seal_parse_stat(text: &str) -> Option<SealStat> {
    let mut parts = text.split(',');
    Some((
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    ))
}

fn read_seal(path: &std::path::Path) -> Option<SealData> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut lines = text.lines();
    if lines.next()? != "rnx-noop-seal v1" {
        return None;
    }
    let mut data = SealData {
        settled: 0,
        key: String::new(),
        scalars: Vec::new(),
        files: Vec::new(),
        trees: Vec::new(),
        absent: Vec::new(),
        pack_digest: None,
        pack_path: None,
        runtime_sha: String::new(),
        runtime_abi: 0,
    };
    let mut seen_settled = false;
    for line in lines {
        if let Some(rest) = line.strip_prefix("settled=") {
            data.settled = rest.parse().ok()?;
            seen_settled = true;
        } else if let Some(rest) = line.strip_prefix("key=") {
            data.key = rest.to_string();
        } else if let Some(rest) = line.strip_prefix("pack_digest=") {
            data.pack_digest = (rest != "-").then(|| rest.to_string());
        } else if let Some(rest) = line.strip_prefix("pack_path=") {
            data.pack_path = (rest != "-").then(|| std::path::PathBuf::from(rest));
        } else if let Some(rest) = line.strip_prefix("runtime=") {
            let (sha, abi) = rest.split_once('/')?;
            data.runtime_sha = sha.to_string();
            data.runtime_abi = abi.parse().ok()?;
        } else if let Some(rest) = line.strip_prefix("scalar.") {
            let (name, value) = rest.split_once('=')?;
            data.scalars.push((name.to_string(), value.to_string()));
        } else if let Some(rest) = line.strip_prefix("tree.") {
            let mut fields = rest.split('\t');
            let label = fields.next()?.to_string();
            let kind = fields.next()?;
            let root = fields.next()?;
            data.trees.push(SealTree {
                label,
                all_files: kind == "all",
                root: std::path::PathBuf::from(root),
            });
        } else if let Some(rest) = line.strip_prefix("absent=") {
            data.absent.push(std::path::PathBuf::from(rest));
        } else if let Some(rest) = line.strip_prefix("f\t") {
            let mut fields = rest.split('\t');
            let label = fields.next()?.to_string();
            let path = std::path::PathBuf::from(fields.next()?);
            let stat = seal_parse_stat(fields.next()?)?;
            data.files.push(SealFile { label, path, stat });
        } else {
            return None;
        }
    }
    seen_settled.then_some(data)
}

fn write_seal(path: &std::path::Path, data: &SealData) -> bool {
    let Some(text) = seal_serialize(data) else {
        return false;
    };
    let tmp = path.with_extension(format!(
        "noop-seal.tmp-{}",
        std::process::id()
    ));
    if std::fs::write(&tmp, text).is_err() {
        return false;
    }
    std::fs::rename(&tmp, path).is_ok()
}

fn bump_seal(out_path: &std::path::Path) -> bool {
    let path = seal_path_for(out_path);
    let Some(mut data) = read_seal(&path) else {
        return false;
    };
    data.settled = data.settled.saturating_add(1).min(2);
    write_seal(&path, &data)
}

const SEAL_TREE_CAP: usize = 100_000;

fn seal_walk(dir: &std::path::Path, all_files: bool, out: &mut Vec<std::path::PathBuf>) -> bool {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return out.len() <= SEAL_TREE_CAP,
    };
    let mut paths: Vec<std::path::PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if out.len() > SEAL_TREE_CAP {
            return false;
        }
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.file_type().is_dir() {
            let skip = path
                .file_name()
                .is_some_and(|n| n == "target" || n == ".git" || n == ".rnx-cache");
            if !skip && !seal_walk(&path, all_files, out) {
                return false;
            }
        } else if meta.file_type().is_file()
            && (all_files || path.extension().is_some_and(|e| e == "rnx"))
        {
            out.push(path);
        }
    }
    true
}

fn seal_scalars_now(
    release: bool,
    opt_level: u8,
    debug: bool,
    jobs: usize,
    memory_cap: u64,
    prefer: frontend::native::NativePrefer,
    entry: &str,
    target_arg: Option<&str>,
    bench_harness: Option<&str>,
    cpu_versions: &str,
    effective: &str,
    config_fingerprint: &str,
) -> Option<Vec<(String, String)>> {
    let exe = std::env::current_exe().ok()?;
    let exe_stat = seal_stat_of(&exe)?;
    let sysroot_root = sysroot::Sysroot::discover(None)
        .root()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "-".to_string());
    let vendor_env = std::env::var("RNX_VENDOR_DIR")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "-".to_string());
    Some(vec![
        ("version".to_string(), env!("CARGO_PKG_VERSION").to_string()),
        (
            "exe".to_string(),
            format!("{}|{}", exe.display(), seal_stat_csv(&exe_stat)),
        ),
        ("release".to_string(), release.to_string()),
        ("opt".to_string(), opt_level.to_string()),
        ("debug".to_string(), debug.to_string()),
        ("jobs".to_string(), jobs.to_string()),
        ("memcap".to_string(), memory_cap.to_string()),
        ("prefer".to_string(), format!("{prefer:?}")),
        ("entry".to_string(), entry.to_string()),
        (
            "target_arg".to_string(),
            target_arg.unwrap_or("-").to_string(),
        ),
        (
            "bench".to_string(),
            bench_harness.unwrap_or("-").to_string(),
        ),
        ("cpu_versions".to_string(), cpu_versions.to_string()),
        ("effective".to_string(), effective.to_string()),
        ("host".to_string(), linker::host_triple().0),
        ("llvm".to_string(), llvm::LLVM_VERSION.to_string()),
        (
            "config_fp".to_string(),
            frontend::cache::fingerprint_hex(&[config_fingerprint.as_bytes()]),
        ),
        (
            "stdlib".to_string(),
            {
                let pin_bytes = std::fs::read(frontend::stdlib_seed::std_pin_path())
                    .unwrap_or_default();
                let index_path =
                    frontend::fetch::store_root().join("registry.index.json");
                let index_stamp = seal_stat_of(&index_path)
                    .map(|s| seal_stat_csv(&s))
                    .unwrap_or_else(|| "absent".to_string());
                format!(
                    "{}|{}",
                    frontend::cache::fingerprint_hex(&[&pin_bytes]),
                    index_stamp
                )
            },
        ),
        ("vendor_env".to_string(), vendor_env),
        ("sysroot_root".to_string(), sysroot_root),
    ])
}

struct SealCollect {
    files: Vec<SealFile>,
    trees: Vec<SealTree>,
    absent: Vec<std::path::PathBuf>,
}

fn seal_push_file(
    collect: &mut SealCollect,
    label: &str,
    path: &std::path::Path,
) -> bool {
    let Some(stat) = seal_stat_of(path) else {
        return false;
    };
    if !collect
        .files
        .iter()
        .any(|f| f.label == label && f.path == path)
    {
        collect.files.push(SealFile {
            label: label.to_string(),
            path: path.to_path_buf(),
            stat,
        });
    }
    true
}

fn seal_push_tree(
    collect: &mut SealCollect,
    label: &str,
    all_files: bool,
    root: &std::path::Path,
) -> bool {
    let mut found = Vec::new();
    if !seal_walk(root, all_files, &mut found) {
        return false;
    }
    collect.trees.push(SealTree {
        label: label.to_string(),
        all_files,
        root: root.to_path_buf(),
    });
    for path in &found {
        if !seal_push_file(collect, label, path) {
            return false;
        }
    }
    true
}

fn seal_push_or_absent(
    collect: &mut SealCollect,
    label: &str,
    path: &std::path::Path,
) -> bool {
    if std::fs::symlink_metadata(path).is_ok() {
        seal_push_file(collect, label, path)
    } else {
        collect.absent.push(path.to_path_buf());
        true
    }
}

fn collect_seal_inputs(
    root: &std::path::Path,
    input: &str,
    bundled: &[std::path::PathBuf],
    pack_path: Option<&std::path::Path>,
    sysroot_root: Option<&std::path::Path>,
    artifact: &std::path::Path,
) -> Option<SealCollect> {
    let mut collect = SealCollect {
        files: Vec::new(),
        trees: Vec::new(),
        absent: Vec::new(),
    };
    if !seal_push_file(&mut collect, "input", std::path::Path::new(input)) {
        return None;
    }
    if !seal_push_or_absent(
        &mut collect,
        "manifest",
        &root.join(frontend::project::MANIFEST_FILE),
    ) {
        return None;
    }
    if !seal_push_or_absent(&mut collect, "deplock", &root.join("Project.deplock")) {
        return None;
    }
    if !seal_push_tree(&mut collect, "root", false, root) {
        return None;
    }
    let manifest = frontend::project::load_manifest(root)
        .ok()
        .flatten()
        .and_then(|m| m.project);
    if let Some(cfg) = &manifest {
        for (name, target) in &cfg.entries.bins {
            if !seal_value_clean(name)
                || !seal_push_file(&mut collect, "entry", &root.join(target))
            {
                return None;
            }
        }
        for extra in cfg
            .entries
            .lib
            .as_deref()
            .into_iter()
            .chain(cfg.entries.cabi.as_deref())
        {
            if !seal_push_file(&mut collect, "entry", &root.join(extra)) {
                return None;
            }
        }
        for (name, spec) in &cfg.dependencies {
            if !seal_value_clean(name) {
                return None;
            }
            let path = match spec {
                frontend::project::DependencySpec::Path { path, .. } => Some(path.clone()),
                frontend::project::DependencySpec::Alias { .. } => {
                    let scope = frontend::project::find_workspace_root(root)
                        .unwrap_or_else(|| root.to_path_buf());
                    match frontend::modules::resolve_alias_spec(
                        &scope,
                        cfg,
                        name,
                        &mut Vec::new(),
                    ) {
                        Ok((_, frontend::project::DependencySpec::Path { path, .. })) => {
                            Some(path)
                        }
                        _ => None,
                    }
                }
                _ => None,
            };
            if let Some(path) = path {
                let dep_root = root.join(&path);
                let label = format!("dep:{name}");
                if !seal_push_or_absent(
                    &mut collect,
                    &format!("dep-manifest:{name}"),
                    &dep_root.join(frontend::project::MANIFEST_FILE),
                ) || !seal_push_tree(&mut collect, &label, false, &dep_root)
                {
                    return None;
                }
            }
        }
    }
    for path in bundled {
        if !seal_push_file(&mut collect, "bundled", path) {
            return None;
        }
    }
    if let Ok(vendor) = std::env::var("RNX_VENDOR_DIR")
        && !vendor.is_empty()
        && !seal_push_tree(
            &mut collect,
            "vendor",
            false,
            std::path::Path::new(&vendor),
        )
    {
        return None;
    }
    if let Some(pack) = pack_path
        && !seal_push_tree(&mut collect, "pack", true, pack)
    {
        return None;
    }
    if let Some(sysroot) = sysroot_root
        && !seal_push_tree(&mut collect, "sysroot", true, sysroot)
    {
        return None;
    }
    for (index, dir) in frontend::cache::stdlib_source_dirs().iter().enumerate() {
        if !seal_push_tree(&mut collect, &format!("stdlib:{index}"), true, dir) {
            return None;
        }
    }
    if !seal_push_file(&mut collect, "artifact", artifact) {
        return None;
    }
    collect.files.sort_by(|a, b| a.label.cmp(&b.label).then_with(|| a.path.cmp(&b.path)));
    Some(collect)
}

fn seal_effective_target(
    root: &std::path::Path,
    target_arg: Option<&str>,
) -> Option<sysroot::target::Target> {
    let loaded = match target_arg {
        Some(triple) => {
            frontend::project::load_manifest_for_triple(root, Some(triple))
                .or_else(|_| frontend::project::load_manifest(root))
        }
        None => frontend::project::load_manifest(root),
    }
    .ok()?;
    let project_targets = match &loaded {
        Some(m) => m
            .project
            .as_ref()
            .map(|cfg| cfg.targets.clone())
            .unwrap_or_default(),
        None => Vec::new(),
    };
    sysroot::target::select_target(target_arg, &project_targets).ok()
}

struct SealCheck {
    settled: u32,
    hit: bool,
    reason: String,
}

fn seal_check(
    out_path: &std::path::Path,
    scalars_now: &[(String, String)],
) -> SealCheck {
    let miss = |settled: u32, reason: String| SealCheck {
        settled,
        hit: false,
        reason,
    };
    let path = seal_path_for(out_path);
    let Some(data) = read_seal(&path) else {
        return miss(0, "no readable seal".to_string());
    };
    let settled = data.settled;
    let scalar = |name: &str| {
        data.scalars
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.clone())
    };
    if data.scalars.len() != scalars_now.len() {
        return miss(settled, "scalar set changed".to_string());
    }
    for (name, value) in scalars_now {
        if scalar(name).as_deref() != Some(value.as_str()) {
            return miss(settled, format!("scalar {name} changed"));
        }
    }
    for absent in &data.absent {
        if std::fs::symlink_metadata(absent).is_ok() {
            return miss(settled, format!("{} appeared", absent.display()));
        }
    }
    for file in &data.files {
        match seal_stat_of(&file.path) {
            Some(stat) if stat == file.stat => {}
            _ => return miss(settled, format!("{} changed", file.path.display())),
        }
    }
    for tree in &data.trees {
        let mut found = Vec::new();
        if !seal_walk(&tree.root, tree.all_files, &mut found) {
            return miss(settled, format!("tree {} exceeds cap", tree.root.display()));
        }
        let mut recorded: Vec<std::path::PathBuf> = data
            .files
            .iter()
            .filter(|f| f.label == tree.label)
            .map(|f| f.path.clone())
            .collect();
        recorded.sort();
        found.sort();
        if recorded != found {
            return miss(settled, format!("tree {} file set changed", tree.root.display()));
        }
    }
    let effective = scalar("effective").unwrap_or_default();
    let host = scalar("host").unwrap_or_default();
    let custom_sysroot = scalar("sysroot_root").is_some_and(|v| v != "-");
    match &data.pack_digest {
        Some(digest) => {
            if !custom_sysroot
                && sysroot::store::Store::default_store()
                    .current_digest(&effective)
                    .as_deref()
                    != Some(digest.as_str())
            {
                return miss(settled, "target pack changed".to_string());
            }
        }
        None => {
            if !custom_sysroot
                && effective != host
                && sysroot::store::Store::default_store()
                    .current_digest(&effective)
                    .is_some()
            {
                return miss(settled, "target pack appeared".to_string());
            }
        }
    }
    SealCheck {
        settled,
        hit: true,
        reason: String::new(),
    }
}

fn early_fresh_path(
    input: &str,
    root: &std::path::Path,
    entry: &str,
    release: bool,
    opt_level: u8,
    target_triple: Option<&str>,
    debug: bool,
    jobs: usize,
    memory_cap: u64,
    prefer: frontend::native::NativePrefer,
    bench_harness: Option<&str>,
    cpu_versions: &str,
    trampoline_archive: bool,
) -> Option<std::path::PathBuf> {
    let loaded = match target_triple {
        Some(triple) => frontend::project::load_manifest_for_triple(root, Some(triple))
            .or_else(|_| frontend::project::load_manifest(root)),
        None => frontend::project::load_manifest(root),
    };
    let manifest = loaded.ok()?;
    let project_targets = match &manifest {
        Some(m) => m
            .project
            .as_ref()
            .map(|cfg| cfg.targets.clone())
            .unwrap_or_default(),
        None => Vec::new(),
    };
    let selected = sysroot::target::select_target(target_triple, &project_targets).ok()?;
    let compile_target_owned = (target_triple.is_some() || !project_targets.is_empty())
        .then(|| selected.triple.clone());
    let host = linker::host_triple().0;
    if selected.triple != host {
        let pinned = frontend::deplock::ProjectDepLock::load(root)
            .ok()
            .flatten()
            .and_then(|lock| lock.sysroots.get(&selected.triple).cloned())
            .is_some();
        let local = frontend::sysroot::configured_root().is_some()
            || pinned
            || sysroot::store::Store::default_store()
                .current(&selected.triple)
                .is_some();
        if !local {
            return None;
        }
    }
    let resolved_pack = super::resolve_target_pack(root, &selected, &host).ok()?;
    let resolved_runtime = super::resolve_runtime(resolved_pack.as_ref()).ok()?;
    let runtime_abi = resolved_pack
        .as_ref()
        .and_then(|pack| pack.pack.as_ref())
        .map(|pack| pack.manifest.runtime.abi)
        .unwrap_or(runtime::archive::ABI);
    let out_path = default_out_path(
        input,
        root,
        release,
        if selected.object == sysroot::target::ObjectFormat::Wasm {
            ".wasm"
        } else {
            ""
        },
        bench_harness.is_some(),
    );
    if !out_path.is_file() {
        return None;
    }
    let stamp = match out_path.file_name().map(|s| s.to_string_lossy().into_owned()) {
        Some(stem) => out_path.with_file_name(format!("{stem}.fingerprint")),
        None => out_path.with_file_name(".fingerprint"),
    };
    let inputs_path = fingerprint_inputs_path(&stamp);
    let (recorded_key, bundled) = read_fingerprint_inputs(&inputs_path)?;
    let stamp_key = std::fs::read_to_string(&stamp).ok()?;
    if stamp_key.trim() != recorded_key {
        return None;
    }
    let key = build_key(
        input,
        root,
        entry,
        release,
        opt_level,
        compile_target_owned.as_deref(),
        debug,
        jobs,
        memory_cap,
        prefer,
        &bundled,
        resolved_pack
            .as_ref()
            .and_then(|pack| pack.digest.as_deref()),
        &resolved_runtime.sha256,
        runtime_abi,
        bench_harness,
        cpu_versions,
        trampoline_archive,
    );
    if key != recorded_key {
        return None;
    }
    Some(out_path)
}

fn project_name_invalid(name: &str) -> bool {
    if name.is_empty() || name.contains("..") || name.contains('\\') {
        return true;
    }
    if name.chars().any(|c| c.is_control()) {
        return true;
    }
    if name.starts_with('@') {
        return !frontend::project::is_package_name(name);
    }
    name.contains('/')
}

fn validate_project_name(root: &std::path::Path) {
    let name = frontend::project::load_manifest(root)
        .ok()
        .flatten()
        .and_then(|m| m.project.map(|p| p.name.clone()));
    if let Some(name) = name
        && project_name_invalid(&name)
    {
        println!(
            "{}",
            diagnostics::Diagnostic::new(
                diagnostics::Code::E108,
                format!("invalid project name `{name}` for build output"),
            )
        );
        std::process::exit(1);
    }
}

fn default_out_path(
    input: &str,
    root: &std::path::Path,
    release: bool,
    suffix: &str,
    bench: bool,
) -> std::path::PathBuf {
    let stem = frontend::project::load_manifest(root)
        .ok()
        .flatten()
        .and_then(|m| m.project.map(|p| p.name.clone()))
        .map(|n| cli::sanitize_lib_name(&n))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            std::path::Path::new(input)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "a.out".to_string())
        });
    let profile = if bench {
        "bench".to_string()
    } else {
        profile_name(release).to_string()
    };
    frontend::cache::project_cache_dir(root)
        .join("build")
        .join(profile)
        .join(format!("{stem}{suffix}"))
}

fn profile_artifact(root: &std::path::Path, release: bool, filename: &str) -> std::path::PathBuf {
    let dir = frontend::cache::project_cache_dir(root)
        .join("build")
        .join(profile_name(release));
    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!("error: cannot create {}: {e}", dir.display());
        std::process::exit(1);
    }
    dir.join(filename)
}

fn project_root_for(input: &str) -> std::path::PathBuf {
    let anchor = std::path::Path::new(input)
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    match frontend::project::find_project_root(&anchor) {
        Some(root) => root,
        None => {
            if anchor.is_absolute() {
                anchor
            } else {
                std::env::current_dir()
                    .map(|cwd| cwd.join(anchor))
                    .unwrap_or_else(|_| std::path::PathBuf::from("."))
            }
        }
    }
}
fn env_flag_enabled(name: &str) -> bool {
    match std::env::var(name) {
        Ok(v) => matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"),
        Err(_) => false,
    }
}

pub(super) fn run_build(path: Option<std::path::PathBuf>, entry: String, release: bool, lib: bool, lib_prefix: Option<String>, emit_obj: bool, target_triple: Option<String>, locked: bool, _opt_level: String, time_passes: bool, trace: Option<std::path::PathBuf>, debug: bool, jobs: Option<usize>, memory_cap: Option<u64>, package: Option<String>, context: Option<std::path::PathBuf>, deny_perf_lints: Vec<String>, show_perf_notes: bool, fix: bool, fix_force: bool, fix_keep_backup: bool, expand_macros: bool, bench_harness: Option<String>, verbose: bool, quiet: bool, _prefer: frontend::native::NativePrefer, cpu_versions: Option<cli::args::CpuVersionsArg>, mesh: bool, mesh_peers: Vec<String>, trampoline_archive: bool) {
            let resolved = frontend::config::resolve::current();
            let jobs = resolved.jobs().or(jobs);
            let memory_cap = resolved.memory_cap().or(memory_cap);
            let opt_level = resolved.opt_level().to_string();
            let debug = resolved.debug() || debug;
            let prefer = resolved.native_prefer();
            let path = path.map(|p| p.to_string_lossy().into_owned());
            let opt_level = parse_opt_level(&opt_level);
            let deny_raw: Vec<String> = if deny_perf_lints.is_empty() {
                std::env::var("RNX_DENY_PERF_LINTS").map(|v| vec![v]).unwrap_or_default()
            } else {
                deny_perf_lints
            };
            let deny = match cli::report::parse_deny_perf(&deny_raw) {
                Ok(d) => d,
                Err(e) => {
                    eprintln!("error: {e}");
                    std::process::exit(2);
                }
            };
            if !deny.is_empty() && (lib || emit_obj) {
                eprintln!("error: --deny-perf-lints is only supported for executable builds");
                std::process::exit(2);
            }
            if lib_prefix.is_some() && !lib {
                eprintln!("error: --lib-prefix needs --lib");
                std::process::exit(2);
            }
            if fix && (lib || emit_obj) {
                eprintln!("error: --fix is only supported for executable builds");
                std::process::exit(2);
            }
            if trampoline_archive && (lib || emit_obj) {
                eprintln!("error: --trampoline-archive is only supported for executable builds");
                std::process::exit(2);
            }
            if fix && deny.denies("P201") {
                eprintln!("error: --fix cannot be combined with --deny-perf-lints for P201 (run `build --fix` first, then `build --deny-perf-lints`)");
                std::process::exit(2);
            }
            if fix && deny.denies("P203") {
                eprintln!("error: --fix cannot be combined with --deny-perf-lints for P203 (run `build --fix` first, then `build --deny-perf-lints`)");
                std::process::exit(2);
            }
            let show_notes = show_perf_notes || env_flag_enabled("RNX_SHOW_PERF_NOTES");
            let mut target = cli::resolve_scope_target(path.as_deref(), package.as_deref())
                .unwrap_or_else(|e| {
                    eprintln!("{e}");
                    std::process::exit(1);
                });
            if let Some(dir) = context.as_deref() {
                match resolve_context_root(dir) {
                    Some(root) => target.scope_root = Some(root),
                    None => {
                        eprintln!("error: --context {} has no Project.config", dir.display());
                        std::process::exit(1);
                    }
                }
            }
            let input = target.entry;
            let root = project_root_for(&input);
            let scope_root = target.scope_root.clone().unwrap_or_else(|| root.clone());
            let mesh_summary = super::mesh_coord::run_mesh_phase(
                &root,
                target_triple.as_deref(),
                mesh,
                &mesh_peers,
                verbose,
            );
            let seal_mode_now = seal_mode();
            let seal_gate = seal_mode_now != SealMode::Off
                && !lib
                && !emit_obj
                && !trampoline_archive
                && !fix
                && deny.is_empty()
                && !show_notes
                && scope_root == root
                && !expand_macros
                && !time_passes
                && trace.is_none();
            let seal_selected = seal_gate
                .then(|| seal_effective_target(&root, target_triple.as_deref()))
                .flatten();
            let seal_candidate = seal_selected.as_ref().map(|selected| {
                default_out_path(
                    &input,
                    &root,
                    release,
                    if selected.object == sysroot::target::ObjectFormat::Wasm {
                        ".wasm"
                    } else {
                        ""
                    },
                    bench_harness.is_some(),
                )
            });
            let seal_scalars = match (&seal_selected, seal_gate) {
                (Some(selected), true)
                    if seal_candidate.as_ref().is_some_and(|c| c.is_file()) =>
                {
                    seal_scalars_now(
                    release,
                    opt_level,
                    debug,
                    cli::resolve_jobs(jobs),
                    cli::resolve_memory_cap(memory_cap),
                    prefer,
                    &entry,
                    target_triple.as_deref(),
                    bench_harness.as_deref(),
                    cli::args::resolve_cpu_versions(cpu_versions).as_str(),
                    &selected.triple,
                    &resolved.fingerprint(),
                    )
                }
                _ => None,
            };
            if seal_gate
                && let (Some(candidate), Some(scalars)) = (&seal_candidate, &seal_scalars)
                && candidate.is_file()
            {
                let check = seal_check(candidate, scalars);
                match seal_mode_now {
                    SealMode::Enforce if check.hit && check.settled >= 2 => {
                        if locked {
                            let locked_ok = match &target.scope_root {
                                Some(locked_root) => {
                                    cli::enforce_locked_at_with(locked_root, prefer)
                                }
                                None => Err(cli::missing_lock()),
                            };
                            if let Err(e) = locked_ok {
                                eprintln!("{e}");
                                std::process::exit(1);
                            }
                        }
                        if verbose {
                            eprintln!("noop-seal: hit (settled={})", check.settled);
                        }
                        println!("artifact: {} (fresh)", candidate.display());
                        print_mesh_summary(&mesh_summary);
                        return;
                    }
                    SealMode::Shadow => {
                        if verbose {
                            if check.hit && check.settled >= 2 {
                                eprintln!("noop-seal: would-skip (shadow)");
                            } else if check.hit {
                                eprintln!(
                                    "noop-seal: stats match but unsettled ({}/2), verifying full key (shadow)",
                                    check.settled
                                );
                            } else if check.settled >= 2 {
                                eprintln!(
                                    "noop-seal: disagreement: {} (shadow)",
                                    check.reason
                                );
                            }
                        }
                    }
                    _ => {}
                }
            }
            validate_project_name(&root);
            frontend::cache::register_project_root(
                &frontend::cache::global_cache_dir(),
                &root,
                None,
                frontend::cache::unix_now_secs(),
            );
            if verbose {
                eprintln!("rnx: building {input} ({})", if release { "release" } else { "debug" });
                eprintln!(
                    "rnx: profile={} lto={:?} opt={}",
                    resolved.profile(),
                    resolved.lto(),
                    resolved.opt_level()
                );
            }
            let jobs_resolved = cli::resolve_jobs(jobs);
            if !lib
                && !emit_obj
                && !fix
                && deny.is_empty()
                && !show_notes
                && scope_root == root
                && !expand_macros
                && !time_passes
                && trace.is_none()
                && let Some(fresh) = early_fresh_path(
                    &input,
                    &root,
                    &entry,
                    release,
                    opt_level,
                    target_triple.as_deref(),
                    debug,
                    jobs_resolved,
                    cli::resolve_memory_cap(memory_cap),
                    prefer,
                    bench_harness.as_deref(),
                    cli::args::resolve_cpu_versions(cpu_versions).as_str(),
                    trampoline_archive,
                )
            {
                if locked {
                    let locked_ok = match &target.scope_root {
                        Some(locked_root) => cli::enforce_locked_at_with(locked_root, prefer),
                        None => Err(cli::missing_lock()),
                    };
                    if let Err(e) = locked_ok {
                        eprintln!("{e}");
                        std::process::exit(1);
                    }
                }
                if seal_mode_now != SealMode::Off {
                    let seal_path = seal_path_for(&fresh);
                    let seal_current = seal_path.is_file()
                        && seal_scalars
                            .as_ref()
                            .is_some_and(|s| seal_check(&fresh, s).hit);
                    if seal_current {
                        let _ = bump_seal(&fresh);
                    } else if let (Some(selected), Some(scalars)) =
                        (&seal_selected, &seal_scalars)
                    {
                        let stamp = match fresh.file_name().map(|s| s.to_string_lossy().into_owned())
                        {
                            Some(stem) => fresh.with_file_name(format!("{stem}.fingerprint")),
                            None => fresh.with_file_name(".fingerprint"),
                        };
                        let inputs_path = fingerprint_inputs_path(&stamp);
                        if let Some((recorded_key, bundled)) =
                            read_fingerprint_inputs(&inputs_path)
                            && let Ok(resolved_pack) = super::resolve_target_pack(
                                &root,
                                selected,
                                &linker::host_triple().0,
                            )
                            && let Ok(resolved_runtime) =
                                super::resolve_runtime(resolved_pack.as_ref())
                            && let Some(collect) = collect_seal_inputs(
                                &root,
                                &input,
                                &bundled,
                                resolved_pack.as_ref().map(|p| p.path.as_path()),
                                sysroot::Sysroot::discover(None).root(),
                                &fresh,
                            )
                        {
                            let data = SealData {
                                settled: 1,
                                key: recorded_key,
                                scalars: scalars.clone(),
                                files: collect.files,
                                trees: collect.trees,
                                absent: collect.absent,
                                pack_digest: resolved_pack
                                    .as_ref()
                                    .and_then(|p| p.digest.clone()),
                                pack_path: resolved_pack
                                    .as_ref()
                                    .map(|p| p.path.clone()),
                                runtime_sha: resolved_runtime.sha256,
                                runtime_abi: resolved_runtime.abi,
                            };
                            let _ = write_seal(&seal_path, &data);
                        }
                    }
                }
                println!("artifact: {} (fresh)", fresh.display());
                print_mesh_summary(&mesh_summary);
                super::cache::auto_gc_at_completion(
                    &frontend::cache::global_cache_dir(),
                    std::slice::from_ref(&root),
                );
                return;
            }
            let mut shared_graph = Some(if bench_harness.is_some() {
                let keep = cli::harness_prelude_keep();
                frontend::modules::ModuleGraph::build_collecting_parallel_with_keep(
                    std::path::Path::new(&input),
                    jobs_resolved.max(1),
                    &keep,
                )
            } else {
                frontend::modules::ModuleGraph::build_collecting_parallel(
                    std::path::Path::new(&input),
                    jobs_resolved.max(1),
                )
            });
            let security_issues = match &shared_graph {
                Some(Ok(graph)) => {
                    frontend::security::verify_entry_with_graph(std::path::Path::new(&input), graph)
                }
                // A failed graph build yields no security issues, matching
                // verify_entry, which returns empty when its graph fails.
                _ => Vec::new(),
            };
            if !security_issues.is_empty() {
                eprint!("{}", cli::report::render_security_issues(&security_issues));
                std::process::exit(1);
            }
            let (selected_target, project_targets) =
                match super::activate_target(&root, target_triple.as_deref()) {
                    Ok(target) => target,
                    Err(e) => {
                        eprintln!("{e}");
                        std::process::exit(1);
                    }
                };
            let compile_target_owned = (target_triple.is_some() || !project_targets.is_empty())
                .then(|| selected_target.triple.clone());
            let compile_target = compile_target_owned.as_deref();
            let host_target = linker::host_target().ok();
            let host = host_target
                .as_ref()
                .map(|target| target.triple.clone())
                .unwrap_or_else(|| linker::host_triple().0);
            let effective = selected_target.triple.as_str();
            let cross = effective != host;
            let host_linkable_musl = selected_target.libc == TargetLibc::Musl
                && selected_target.arch == TargetArch::X86_64
                && host_target.as_ref().is_some_and(|target| {
                    target.arch == TargetArch::X86_64 && target.os == TargetOs::Linux
                });
            let object_coff = selected_target.object == sysroot::target::ObjectFormat::Coff;
            let object_macho = selected_target.object == sysroot::target::ObjectFormat::MachO;
            let object_wasm = selected_target.object == sysroot::target::ObjectFormat::Wasm;
            let freestanding_none = selected_target.os == TargetOs::None;
            let imported_packages = match &shared_graph {
                Some(Ok(graph)) => cli::imported_rust_configs_with_graphs(
                    &[std::path::PathBuf::from(&input)],
                    jobs_resolved,
                    std::slice::from_ref(graph),
                ),
                _ => cli::imported_rust_configs(
                    &[std::path::PathBuf::from(&input)],
                    jobs_resolved,
                ),
            };
            let lto_enabled = {
                use frontend::rustdep::graph::requests_from_config;
                use frontend::rustdep::toolchain::llvm_compatible;
                let mut configs: Vec<(std::path::PathBuf, std::sync::Arc<frontend::project::ProjectConfig>)> =
                    match frontend::project::load_manifest(&scope_root).ok().flatten() {
                        Some(m) => match &m.workspace {
                            Some(ws) => frontend::project::resolve_workspace_members(&scope_root, ws)
                                .ok()
                                .map(|members| members.values().map(|(dir, cfg)| (dir.clone(), cfg.clone())).collect())
                                .unwrap_or_default(),
                            None => m.project.clone().into_iter().map(|cfg| (scope_root.clone(), cfg)).collect(),
                        },
                        None => Vec::new(),
                    };
                configs.extend(imported_packages.iter().map(|(dir, cfg)| (dir.clone(), std::sync::Arc::new(cfg.clone()))));
                let has_rust = configs.iter().any(|(root, cfg)| !requests_from_config(cfg, root).is_empty());
                release
                    && resolved.lto() != frontend::rustdep::bridge::LtoMode::Off
                    && !lib
                    && !object_wasm
                    && !object_coff
                    && !object_macho
                    && has_rust
                    && cli::detect_toolchain_cached()
                        .map(|toolchain| llvm_compatible(&toolchain.llvm, llvm::LLVM_VERSION_TRIPLET))
                        .unwrap_or(false)
            };
            if trampoline_archive
                && !(selected_target.os == TargetOs::Linux
                    && selected_target.libc == TargetLibc::Glibc
                    && matches!(selected_target.arch, TargetArch::X86_64 | TargetArch::Aarch64)
                    && !object_coff
                    && !object_macho
                    && !object_wasm
                    && !freestanding_none)
            {
                eprintln!(
                    "{}",
                    diagnostics::Diagnostic::new(
                        diagnostics::Code::E108,
                        "`--trampoline-archive` needs an ELF Linux glibc target (x86_64 or aarch64)",
                    )
                );
                std::process::exit(1);
            }
            if lib && object_wasm {
                eprintln!(
                    "{}",
                    diagnostics::Diagnostic::new(
                        diagnostics::Code::E108,
                        "`--lib` is not supported for wasm targets; build a command module instead",
                    )
                );
                std::process::exit(1);
            }
            let native_cross = (selected_target.arch == TargetArch::Aarch64
                && selected_target.os == TargetOs::Linux)
                || object_coff
                || object_macho
                || object_wasm
                || freestanding_none;
            if cross && !host_linkable_musl && !native_cross && !emit_obj {
                eprintln!(
                    "{}",
                    diagnostics::Diagnostic::new(
                        diagnostics::Code::E108,
                        "cross targets need --emit-obj; linking runs on the host",
                    )
                );
                std::process::exit(1);
            }
            let resolved_pack = if emit_obj {
                None
            } else {
                match super::resolve_target_pack(&root, &selected_target, &host) {
                    Ok(pack) => pack,
                    Err(e) => {
                        eprintln!("{e}");
                        std::process::exit(1);
                    }
                }
            };
            let resolved_runtime = match super::resolve_runtime(resolved_pack.as_ref()) {
                Ok(runtime) => runtime,
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
            };
            let link_sysroot = match &resolved_pack {
                Some(pack) => sysroot::Sysroot::custom(pack.path.clone()),
                None => sysroot::Sysroot::discover(None),
            };
            let pack_selected = resolved_pack
                .as_ref()
                .is_some_and(|pack| pack.pack.is_some());
            let runtime_abi = resolved_pack
                .as_ref()
                .and_then(|pack| pack.pack.as_ref())
                .map(|pack| pack.manifest.runtime.abi)
                .unwrap_or(runtime::archive::ABI);
            if let Some(pack) = &resolved_pack {
                if verbose {
                    eprintln!("rnx: target pack {}", pack.path.display());
                }
                unsafe {
                    std::env::set_var("RNX_TARGET_PACK", &pack.path);
                    match pack.digest.as_deref() {
                        Some(digest) => std::env::set_var("RNX_TARGET_PACK_DIGEST", digest),
                        None => std::env::remove_var("RNX_TARGET_PACK_DIGEST"),
                    }
                }
            }
            if locked {
                let locked_ok = match &target.scope_root {
                    Some(root) => cli::enforce_locked_at_with(root, prefer),
                    None => Err(cli::missing_lock()),
                };
                if let Err(e) = locked_ok {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
            }
            let cfg = cli::CompileConfig {
                time_passes,
                trace: trace.clone(),
                perf_map: false,
                debug,
                jobs: cli::resolve_jobs(jobs),
                memory_cap: cli::resolve_memory_cap(memory_cap),
                expand_macros,
                perf_scan: fix || show_notes || deny.denies("P202") || deny.denies("P203"),
                bench_harness,
                cpu_versions: cli::args::resolve_cpu_versions(cpu_versions),
            };
            if verbose {
                eprintln!("rnx: jobs={} memory-cap={} bytes", cfg.jobs, cfg.memory_cap);
            }
            if fix {
                drop(shared_graph.take());
                let req = cli::fix::FixRequest {
                    input: input.clone(),
                    root: root.clone(),
                    entry: entry.clone(),
                    release,
                    opt_level,
                    package: package.clone(),
                    locked,
                    fix_force,
                    fix_keep_backup,
                    cfg: cfg.clone(),
                };
                match cli::fix::run_fix(&req) {
                    cli::fix::FixOutcome::Done => {}
                    cli::fix::FixOutcome::Exit(code) => std::process::exit(code),
                }
            }
            if lib {
                let theme = diagnostics::theme::AuraTheme::active();
                let mut input = input.clone();
                let anchor = std::path::Path::new(&input)
                    .parent()
                    .map(|p| p.to_path_buf())
                    .unwrap_or_else(|| std::path::PathBuf::from("."));
                if let Some(root) = frontend::project::find_project_root(&anchor)
                    && let Ok(Some(cfg)) = frontend::project::ProjectConfig::load_from_dir(&root)
                {
                    let surface = cfg
                        .cabi_path(&root)
                        .or_else(|| cfg.entries.lib.as_deref().map(|l| root.join(l)));
                    if let Some(surface) = surface {
                        input = surface.to_string_lossy().into_owned();
                    }
                }
                if let Some(prefix) = lib_prefix.as_deref()
                    && !frontend::header::is_valid_prefix(prefix)
                {
                    eprintln!(
                        "{}",
                        diagnostics::Diagnostic::new(
                            diagnostics::Code::E108,
                            format!("invalid --lib-prefix `{prefix}`; use [A-Za-z_][A-Za-z0-9_]*"),
                        )
                    );
                    std::process::exit(1);
                }
                let built = match cli::build_lib_files_cfg_failure(&input, release, opt_level, compile_target, lib_prefix.as_deref().unwrap_or(""), &cfg) {
                    Ok(b) => b,
                    Err(failure) => {
                        eprint!(
                            "{}",
                            cli::report::render_compile_failure(
                                &theme,
                                std::path::Path::new(&input),
                                &failure
                            )
                        );
                        std::process::exit(1);
                    }
                };
                for warning in &built.warnings {
                    eprintln!("{warning}");
                }
                if emit_obj {
                    let obj_path = profile_artifact(&root, release, &format!("lib{}.o", built.package));
                    if let Err(e) = std::fs::write(&obj_path, &built.object) {
                        eprintln!("error: write {}: {e}", obj_path.display());
                        std::process::exit(1);
                    }
                    let header_path = obj_path.with_extension("h");
                    if let Err(e) = std::fs::write(&header_path, &built.header) {
                        eprintln!("error: header {}: {e}", header_path.display());
                        std::process::exit(1);
                    }
                    println!("artifact: {}", obj_path.display());
                    print_mesh_summary(&mesh_summary);
                    super::cache::auto_gc_at_completion(
                        &frontend::cache::global_cache_dir(),
                        std::slice::from_ref(&root),
                    );
                    return;
                }
                let out_path = profile_artifact(&root, release, &format!("lib{}.a", built.package));
                if let Err(e) = linker::bundle_static_library_with_seeds(
                    &built.object,
                    &runtime::archive::BYTES,
                    std::path::Path::new(&out_path),
                    &["rnx_init", "rnx_last_error"],
                ) {
                    eprintln!("error: {e}");
                    std::process::exit(1);
                }
                let header_path = std::path::Path::new(&out_path).with_extension("h");
                if let Err(e) = std::fs::write(&header_path, &built.header) {
                    eprintln!("error: header {}: {e}", header_path.display());
                    std::process::exit(1);
                }
                println!("artifact: {}", out_path.display());
                print_mesh_summary(&mesh_summary);
                super::cache::auto_gc_at_completion(
                    &frontend::cache::global_cache_dir(),
                    std::slice::from_ref(&root),
                );
                return;
            }
            if emit_obj && !lib {
                let theme = diagnostics::theme::AuraTheme::active();
                let bytes = match match shared_graph.take() {
                    Some(graph) => cli::build_files_cfg_with_graph_result_failure(
                        graph,
                        &input,
                        &entry,
                        release,
                        opt_level,
                        compile_target,
                        &cfg,
                    ),
                    None => cli::build_files_cfg_failure(
                        &input,
                        &entry,
                        release,
                        opt_level,
                        compile_target,
                        &cfg,
                    ),
                } {
                    Ok(b) => b,
                    Err(failure) => {
                        eprint!(
                            "{}",
                            cli::report::render_compile_failure(
                                &theme,
                                std::path::Path::new(&input),
                                &failure
                            )
                        );
                        std::process::exit(1);
                    }
                };
                let obj_path = profile_artifact(&root, release, &format!("{}.o", cli::package_name_for(&input)));
                if let Err(e) = std::fs::write(&obj_path, &bytes) {
                    eprintln!("error: write {}: {e}", obj_path.display());
                    std::process::exit(1);
                }
                println!("artifact: {}", obj_path.display());
                print_mesh_summary(&mesh_summary);
                super::cache::auto_gc_at_completion(
                    &frontend::cache::global_cache_dir(),
                    std::slice::from_ref(&root),
                );
                return;
            }
            let wall = std::time::Instant::now();
            let theme = diagnostics::theme::AuraTheme::active();
            let live_theme = diagnostics::theme::AuraTheme::for_stream(diagnostics::theme::Stream::Stderr);
            let live_on = !quiet && cli::term::live_supported();
            let live = std::sync::Arc::new(std::sync::Mutex::new(cli::term::Live::new(quiet)));
            let compile_ticker = live_on.then(|| {
                let live = live.clone();
                let name = cli::package_name_for(&input);
                let detail = format!("{}, {effective}", profile_name(release));
                cli::term::Ticker::start(move |frame| {
                    if let Ok(mut ui) = live.lock() {
                        if ui.due() {
                    ui.set(vec![cli::term::row(
                            &live_theme,
                            cli::term::Mark::Running(frame),
                            &format!("Compiling {name}"),
                            &detail,
                            cli::term::width(),
                        )]);
                    }
                    }
                })
            });
            let built_result = match shared_graph.take() {
                Some(graph) => cli::build_files_staged_cfg_with_graph_result_failure(
                    graph,
                    &input,
                    &entry,
                    release,
                    opt_level,
                    compile_target,
                    &cfg,
                    lto_enabled,
                ),
                None => cli::build_files_staged_cfg_failure(
                    &input,
                    &entry,
                    release,
                    opt_level,
                    compile_target,
                    &cfg,
                    lto_enabled,
                ),
            };
            let built = match built_result {
                Ok(b) => b,
                Err(failure) => {
                    drop(compile_ticker);
                    if let Ok(mut ui) = live.lock() {
                        ui.finish();
                    }
                    eprint!(
                        "{}",
                        cli::report::render_compile_failure(
                            &theme,
                            std::path::Path::new(&input),
                            &failure
                        )
                    );
                    std::process::exit(1);
                }
            };
            drop(compile_ticker);
            if let Ok(mut ui) = live.lock() {
                ui.finish();
            }
            let perf_diags: Vec<diagnostics::Diagnostic> = built
                .perf_diags
                .iter()
                .filter(|d| d.code.is_perf_lint())
                .cloned()
                .collect();
            if !perf_diags.is_empty() || !deny.is_empty() {
                let rendered = cli::report::render_perf_stream(
                    &theme,
                    std::path::Path::new(&input),
                    &perf_diags,
                    &deny,
                    show_notes,
                );
                if !rendered.text.is_empty() {
                    eprint!("{}", rendered.text);
                }
                if !rendered.denied.is_empty() {
                    let mut codes: Vec<String> = rendered
                        .denied
                        .iter()
                        .map(|d| d.code.as_str().to_string())
                        .collect();
                    codes.sort();
                    codes.dedup();
                    eprintln!(
                        "error: build denied by --deny-perf-lints ({}: {} diagnostic(s))",
                        codes.join(", "),
                        rendered.denied.len()
                    );
                    std::process::exit(1);
                }
            }
            let mut declared_system_libs: Vec<String> = frontend::project::load_manifest(&scope_root)
                .ok().flatten().and_then(|manifest| manifest.project)
                .map(|config| config.dependencies.values().filter_map(|dependency| match dependency {
                    frontend::project::DependencySpec::Native { lib, system: true, .. } => Some(lib.clone()),
                    _ => None,
                }).collect())
                .unwrap_or_default();
            for (_, config) in &imported_packages {
                declared_system_libs.extend(config.dependencies.values().filter_map(|dependency| match dependency {
                    frontend::project::DependencySpec::Native { lib, system: true, .. } => Some(lib.clone()),
                    _ => None,
                }));
            }
            declared_system_libs.sort();
            declared_system_libs.dedup();
            let imported_links: Vec<(std::path::PathBuf, std::sync::Arc<frontend::project::ProjectConfig>)> = imported_packages.iter().map(|(dir, cfg)| (dir.clone(), std::sync::Arc::new(cfg.clone()))).collect();
            let link_plan = match frontend::native::resolve_native_links_with(&scope_root, prefer, &built.native_libs, &imported_links) {
                Ok(plan) => plan,
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
            };
            let bundled_paths: Vec<std::path::PathBuf> = link_plan
                .iter()
                .filter_map(|n| n.archive.clone())
                .collect();
            let (out_path, pending_stamp) = {
                    let path = default_out_path(
                        &input,
                        &root,
                        release,
                        if object_wasm { ".wasm" } else { "" },
                        cfg.bench_harness.is_some(),
                    );
                    if let Some(parent) = path.parent() {
                        if let Err(e) = std::fs::create_dir_all(parent) {
                            eprintln!("error: cannot create {}: {e}", parent.display());
                            std::process::exit(1);
                        }
                    }
                    let key = build_key(&input, &root, &entry, release, opt_level, compile_target, debug, cfg.jobs, cfg.memory_cap, prefer, &bundled_paths, resolved_pack.as_ref().and_then(|pack| pack.digest.as_deref()), &resolved_runtime.sha256, runtime_abi, cfg.bench_harness.as_deref(), cfg.cpu_versions.as_str(), trampoline_archive);
                    let stamp = match path.file_name().map(|s| s.to_string_lossy().into_owned()) {
                        Some(stem) => path.with_file_name(format!("{stem}.fingerprint")),
                        None => path.with_file_name(".fingerprint"),
                    };
                    let inputs_path = fingerprint_inputs_path(&stamp);
                    let fresh = std::fs::read_to_string(&stamp).map(|s| s.trim() == key).unwrap_or(false);
                    if fresh && path.is_file() {
                        if seal_mode_now != SealMode::Off
                            && seal_scalars
                                .as_ref()
                                .is_some_and(|s| seal_check(&path, s).hit)
                        {
                            let _ = bump_seal(&path);
                        }
                        let _ = write_fingerprint_inputs(&inputs_path, &key, &bundled_paths);
                        println!("artifact: {} (fresh)", path.display());
                        print_mesh_summary(&mesh_summary);
                        super::cache::auto_gc_at_completion(
                            &frontend::cache::global_cache_dir(),
                            std::slice::from_ref(&root),
                        );
                        return;
                    }
                    (path.display().to_string(), Some((stamp, inputs_path, key)))
            };
            let target = linker::TargetTriple(effective.to_string());
            let link_start = std::time::Instant::now();
            let rust_bridge = {
                use frontend::rustdep::artifact::build_bridge;
                use frontend::rustdep::bridge::{BridgeInputs, BridgeProfile, LtoMode, bridge_cache_key};
                use frontend::rustdep::graph::{requests_from_config, requests_from_configs, verify_rust_graph};
                use frontend::rustdep::toolchain::{llvm_compatible, llvm_fallback_warning};

                let manifest = frontend::project::load_manifest(&scope_root).ok().flatten();
                let mut configs: Vec<(std::path::PathBuf, std::sync::Arc<frontend::project::ProjectConfig>)> = match &manifest {
                    Some(m) => match &m.workspace {
                        Some(ws) => frontend::project::resolve_workspace_members(&scope_root, ws)
                            .ok()
                            .map(|members| members.values().map(|(dir, cfg)| (dir.clone(), cfg.clone())).collect())
                            .unwrap_or_default(),
                        None => m.project.clone().into_iter().map(|cfg| (scope_root.clone(), cfg)).collect(),
                    },
                    None => Vec::new(),
                };
                configs.extend(imported_packages.iter().map(|(dir, cfg)| (dir.clone(), std::sync::Arc::new(cfg.clone()))));
                let has_rust = configs.iter().any(|(root, cfg)| !requests_from_config(cfg, root).is_empty());
                if !has_rust {
                    None
                } else {
                    let bridge_result = (|| -> Result<frontend::rustdep::artifact::BridgeArtifact, diagnostics::Diagnostic> {
                        let lock = frontend::deplock::ProjectDepLock::load(&scope_root).ok().flatten();
                        let graph = lock.as_ref().and_then(|l| l.rust.as_ref());
                        for (root, cfg) in &configs {
                            verify_rust_graph(cfg, root, graph)?;
                        }
                        let entries: Vec<(&std::path::Path, &frontend::project::ProjectConfig)> =
                            configs.iter().map(|(root, cfg)| (root.as_path(), &**cfg)).collect();
                        let requests = requests_from_configs(&entries);
                        let host = frontend::rustdep::bridge_targets::canonical_target(
                            &frontend::native::host_triple(),
                        )
                        .to_string();
                        let repo = manifest
                            .as_ref()
                            .and_then(|m| m.project.as_ref())
                            .and_then(|p| p.rust_bridge_artifacts.clone());
                        if let (Some(repo), Some(pin), Some(graph)) =
                            (repo, graph.and_then(|g| g.artifact_digest.clone()), graph)
                        {
                            use frontend::rustdep::oci_bridge;
                            let expected = oci_bridge::expected_from_graph(graph, &requests, &host);
                            let key = oci_bridge::published_cache_key(graph, &requests, &host);
                            match oci_bridge::ensure_cached_bridge(
                                &scope_root, &key, &repo, &pin, &expected,
                            ) {
                                Ok(Some(artifact)) => return Ok(artifact),
                                Ok(None) => {}
                                Err(e) => eprintln!("notice: {e}"),
                            }
                            match oci_bridge::acquire_bridge(
                                &scope_root, &key, &repo, &pin, &expected,
                            ) {
                                Ok(artifact) => return Ok(artifact),
                                Err(e) => eprintln!(
                                    "notice: published Rust bridge unavailable: {e}\nnotice: falling back to a local Cargo build"
                                ),
                            }
                        }
                        let toolchain = cli::detect_toolchain_cached()
                            .map_err(|e| diagnostics::Diagnostic::new(diagnostics::Code::E108, e))?;
                        let compatible = llvm_compatible(&toolchain.llvm, llvm::LLVM_VERSION_TRIPLET);
                        if !compatible {
                            eprintln!(
                                "{}",
                                llvm_fallback_warning(&toolchain.llvm, llvm::LLVM_VERSION_TRIPLET)
                            );
                        }
                        let profile = match resolved.profile() {
                            "dev" | "debug" => BridgeProfile::Dev,
                            _ => BridgeProfile::Release,
                        };
                        let bridge_lto = if profile == BridgeProfile::Dev {
                            cli::bridge_dev_lto()
                        } else if lto_enabled {
                            resolved.lto()
                        } else {
                            LtoMode::Off
                        };
                        let inputs = BridgeInputs {
                            requests,
                            rustc_version: toolchain.rustc.clone(),
                            llvm_version: toolchain.llvm.clone(),
                            host: toolchain.host.clone(),
                            profile,
                            lto: bridge_lto,
                            // JIT compiles every wrapper body in the module
                            // graph, including functions the program never
                            // calls, and binds their foreign symbols up front.
                            // AOT bridges can stay usage-filtered; dev bridges
                            // must export the full wrapper surface.
                            used_symbols: if release { built.native_symbols.clone() } else { Vec::new() },
                            native_trace: false,
                            jobs: cli::resolve_jobs(None),
                        };
                        let key = bridge_cache_key(&inputs);
                        let artifact = build_bridge(&scope_root, &key, &inputs, &toolchain)?;
                        Ok(artifact)
                    })();
                    match bridge_result {
                        Ok(path) => Some(path),
                        Err(e) => {
                            eprintln!("{e}");
                            std::process::exit(1);
                        }
                    }
                }
            };
            let mut foreign_libs: Vec<linker::LinkInput> = link_plan
                .iter()
                .filter(|n| n.lib != frontend::rustdep::artifact::NATIVE_LIB_NAME)
                .map(|n| match &n.archive {
                    Some(path) => linker::LinkInput::ArchivePath(path.clone()),
                    None => linker::LinkInput::Lib(n.lib.clone()),
                })
                .collect();
            let mut bundled_archives: Vec<linker::LinkInput> = link_plan
                .iter()
                .filter(|n| n.lib != frontend::rustdep::artifact::NATIVE_LIB_NAME)
                .filter_map(|n| n.archive.clone().map(linker::LinkInput::ArchivePath))
                .collect();
            let system_lib_names: Vec<String> = link_plan
                .iter()
                .filter(|n| n.archive.is_none() && n.lib != frontend::rustdep::artifact::NATIVE_LIB_NAME)
                .map(|n| n.lib.clone())
                .collect();
            if let Some(artifact) = &rust_bridge {
                foreign_libs.push(linker::LinkInput::ArchivePath(artifact.static_path.clone()));
                bundled_archives.push(linker::LinkInput::ArchivePath(artifact.static_path.clone()));
            }
            let mut system_lib_dirs: Vec<std::path::PathBuf> = link_plan
                .iter()
                .filter(|n| n.archive.is_none())
                .flat_map(|n| n.lib_dirs.iter().cloned())
                .collect();
            system_lib_dirs.sort();
            system_lib_dirs.dedup();
            let user_objects: Vec<linker::LinkInput> = built
                .objects
                .into_iter()
                .map(linker::LinkInput::ObjectBytes)
                .collect();
            let trampoline_inputs: Vec<linker::LinkInput> = if trampoline_archive {
                match super::trampoline::build_object(&root, release, opt_level, compile_target, &cfg) {
                    Ok(objects) => objects
                        .into_iter()
                        .map(linker::LinkInput::ObjectBytes)
                        .collect(),
                    Err(e) => {
                        eprintln!("{e}");
                        std::process::exit(1);
                    }
                }
            } else {
                Vec::new()
            };
            let trampoline_runtime: Option<Vec<u8>> = if trampoline_archive {
                match super::trampoline::weaken_runtime_archive(resolved_runtime.bytes()) {
                    Ok(bytes) => Some(bytes),
                    Err(e) => {
                        eprintln!("{e}");
                        std::process::exit(1);
                    }
                }
            } else {
                None
            };
            let native_requested = match std::env::var_os("RNX_NATIVE_LINK") {
                Some(v) if v == "0" => Some(false),
                Some(v) if v == "1" => Some(true),
                Some(_) => Some(false),
                None => None,
            };
            let native_x86 = selected_target.arch == TargetArch::X86_64
                && selected_target.os == TargetOs::Linux;
            let native_arm = selected_target.arch == TargetArch::Aarch64
                && selected_target.os == TargetOs::Linux;
            let native = match native_requested {
                Some(forced) => {
                    if forced && !native_x86 && !native_arm && !object_coff && !object_macho && !object_wasm && !freestanding_none {
                        eprintln!("error: RNX_NATIVE_LINK=1 needs a target with a native backend");
                        std::process::exit(1);
                    }
                    forced || native_arm || object_coff || object_macho || object_wasm || freestanding_none
                }
                None => native_x86 || native_arm || object_coff || object_macho || object_wasm || freestanding_none,
            };
            if native && !native_x86 && !native_arm && !object_coff && !object_macho && !object_wasm && !freestanding_none {
                eprintln!("error: native link needs a target with a native backend");
                std::process::exit(1);
            }
            let musl = selected_target.libc == TargetLibc::Musl;
            // Incremental-link cache: project-local memo of the archive
            // pull order. Cold builds (no plan file yet) take the exact
            // uncached path; the plan only ever accelerates rebuilds.
            // Construction here is in-memory only (one stat for the
            // rewrite gate, no hashing, no reads).
            let link_cache = || linker::plan::CacheCtx {
                dir: frontend::cache::project_cache_dir(&root)
                    .join("link")
                    .join(profile_name(release)),
                toolchain: format!(
                    "rnx={} llvm={} rt={} release={} opt={} target={} debug={} sysroot={} pack={} abi={} lto={:?} bridge={} trampoline={}",
                    env!("CARGO_PKG_VERSION"),
                    llvm::LLVM_VERSION,
                    cli::runtime_archive_hash(),
                    release,
                    opt_level,
                    effective,
                    debug,
                    link_sysroot.identity(),
                    resolved_pack
                        .as_ref()
                        .and_then(|pack| pack.digest.as_deref())
                        .unwrap_or("none"),
                    resolved_runtime.abi,
                    resolved.lto(),
                    rust_bridge.as_ref().map(|artifact| artifact.key.as_str()).unwrap_or("none"),
                    trampoline_archive,
                ),
                allow_write: std::path::Path::new(&out_path).is_file(),
            };
            let link_ticker = live_on.then(|| {
                let live = live.clone();
                let name = cli::package_name_for(&input);
                let detail = format!("{}, {effective}", profile_name(release));
                cli::term::Ticker::start(move |frame| {
                    if let Ok(mut ui) = live.lock() {
                        if ui.due() {
                    ui.set(vec![cli::term::row(
                            &live_theme,
                            cli::term::Mark::Running(frame),
                            &format!("Linking {name}"),
                            &detail,
                            cli::term::width(),
                        )]);
                    }
                    }
                })
            });
            let link_result = if object_macho {
                let mut user_objects = user_objects;
                user_objects.extend(foreign_libs);
                let inputs = match super::macho_link_inputs(
                    resolved_pack.as_ref(),
                    &resolved_runtime,
                    user_objects,
                ) {
                    Ok(inputs) => inputs,
                    Err(e) => {
                        eprintln!("{e}");
                        std::process::exit(1);
                    }
                };
                linker::macho::link(&inputs, std::path::Path::new(&out_path), "start").map(|_| ())
            } else if object_wasm {
                let inputs = match super::wasm_link_inputs(
                    resolved_pack.as_ref(),
                    &resolved_runtime,
                    user_objects,
                ) {
                    Ok(inputs) => inputs,
                    Err(e) => {
                        eprintln!("{e}");
                        std::process::exit(1);
                    }
                };
                linker::wasm::link(&inputs, std::path::Path::new(&out_path))
            } else if object_coff {
                let inputs = match super::pe_link_inputs(
                    resolved_pack.as_ref(),
                    &resolved_runtime,
                    user_objects,
                ) {
                    Ok(inputs) => inputs,
                    Err(e) => {
                        eprintln!("{e}");
                        std::process::exit(1);
                    }
                };
                linker::pe::link(
                    &inputs,
                    std::path::Path::new(&out_path),
                    selected_target.pe_entry(),
                    selected_target.pe_subsystem(),
                )
                .map(|_| ())
            } else if freestanding_none {
                let mut inputs = user_objects;
                inputs.extend(trampoline_inputs.iter().cloned());
                inputs.push(runtime_archive_input(&resolved_runtime, &trampoline_runtime));
                inputs.extend(foreign_libs);
                linker::native::native_link_fully_static_in(
                    &inputs,
                    std::path::Path::new(&out_path),
                    &linker::native::StaticOpts {
                        entry: "_start".to_string(),
                        icf: release,
                        target: target.0.clone(),
                        strip: release,
                        lib_dirs: system_lib_dirs.clone(),
                        runpath: None,
                    },
                    &link_sysroot,
                )
                .map(|_| ())
            } else if musl {
                let mut inputs = user_objects;
                inputs.extend(trampoline_inputs.iter().cloned());
                inputs.push(runtime_archive_input(&resolved_runtime, &trampoline_runtime));
                inputs.extend(foreign_libs);
                linker::native::native_link_fully_static_in(
                    &inputs,
                    std::path::Path::new(&out_path),
                    &linker::native::StaticOpts {
                        entry: "_start".to_string(),
                        icf: release,
                        target: target.0.clone(),
                        strip: release,
                        lib_dirs: system_lib_dirs.clone(),
                        runpath: Some(system_lib_dirs.iter().map(|d| d.display().to_string()).collect::<Vec<_>>().join(":")),
                    },
                    &link_sysroot,
                )
                .map(|_| ())
            } else if native {
                if release && lto_enabled {
                    let mut inputs = user_objects;
                    inputs.extend(trampoline_inputs.iter().cloned());
                    inputs.push(runtime_archive_input(&resolved_runtime, &trampoline_runtime));
                    inputs.extend(rust_bridge.as_ref().map(|artifact| {
                        linker::LinkInput::ArchivePath(artifact.static_path.clone())
                    }));
                    inputs.extend(foreign_libs.iter().filter(|input| matches!(input, linker::LinkInput::Lib(_))).cloned());
                    inputs.extend(declared_system_libs.iter().filter(|lib| !system_lib_names.contains(lib)).map(|lib| linker::LinkInput::Lib(lib.clone())));
                    inputs.extend(rust_bridge.as_ref().into_iter().flat_map(|artifact| artifact.native_libs.iter().map(|lib| linker::LinkInput::Lib(lib.clone()))));
                    let extra_lib_dirs: Vec<std::path::PathBuf> = rust_bridge.as_ref().into_iter().flat_map(|artifact| artifact.native_lib_paths.clone()).collect();
                    linker::lto::link_lto(&inputs, std::path::Path::new(&out_path), &target, &extra_lib_dirs)
                } else if release {
                    let mut inputs = user_objects;
                    inputs.extend(trampoline_inputs.iter().cloned());
                    inputs.push(runtime_archive_input(&resolved_runtime, &trampoline_runtime));
                    inputs.extend(foreign_libs);
                    inputs.extend(rust_bridge.as_ref().into_iter().flat_map(|artifact| artifact.native_libs.iter().map(|lib| linker::LinkInput::Lib(lib.clone()))));
                    let mut lib_dirs = system_lib_dirs.clone();
                    lib_dirs.extend(rust_bridge.as_ref().into_iter().flat_map(|artifact| artifact.native_lib_paths.iter().cloned()));
                    let cache = link_cache();
                    linker::native::native_link_static_cached_in(
                        &inputs,
                        std::path::Path::new(&out_path),
                        &linker::native::StaticOpts {
                            entry: "_start".to_string(),
                            icf: true,
                            target: target.0.clone(),
                            strip: true,
                            lib_dirs,
                            runpath: Some(system_lib_dirs.iter().map(|d| d.display().to_string()).collect::<Vec<_>>().join(":")),
                        },
                        &cache,
                        &link_sysroot,
                    )
                    .map(|_| ())
                } else {
                    match linker::find_shared_runtime_dir().filter(|_| !pack_selected && rust_bridge.is_none()) {
                        Some(lib_dir) => {
                            let mut dyn_libs = vec!["runtime_native".to_string()];
                            dyn_libs.extend(system_lib_names.iter().cloned());
                            dyn_libs.extend(declared_system_libs.iter().filter(|lib| !system_lib_names.contains(lib)).cloned());
                            dyn_libs.push("gcc_s".to_string());
                            let mut lib_dirs = vec![lib_dir.clone()];
                            lib_dirs.extend(system_lib_dirs.iter().cloned());
                            let mut runpath = vec![lib_dir.display().to_string()];
                            runpath.extend(system_lib_dirs.iter().map(|d| d.display().to_string()));
                            let mut dyn_objects = user_objects;
                            dyn_objects.extend(trampoline_inputs.iter().cloned());
                            dyn_objects.extend(bundled_archives);
                            linker::native::native_link_dynamic_in(
                                &dyn_objects,
                                std::path::Path::new(&out_path),
                                &linker::native::DynamicOpts {
                                    entry: "_start".to_string(),
                                    icf: false,
                                    target: target.0.clone(),
                                    lib_dirs,
                                    libs: dyn_libs,
                                    runpath: Some(runpath.join(":")),
                                    strip: false,
                                },
                                &link_sysroot,
                            )
                            .map(|_| ())
                        }
                        None => {
                            let mut inputs = user_objects;
                            inputs.extend(trampoline_inputs.iter().cloned());
                            inputs.push(runtime_archive_input(&resolved_runtime, &trampoline_runtime));
                            inputs.extend(foreign_libs);
                            inputs.extend(declared_system_libs.iter().filter(|lib| !system_lib_names.contains(lib)).map(|lib| linker::LinkInput::Lib(lib.clone())));
                            inputs.extend(rust_bridge.as_ref().into_iter().flat_map(|artifact| artifact.native_libs.iter().map(|lib| linker::LinkInput::Lib(lib.clone()))));
                            inputs.push(linker::LinkInput::Lib("gcc_s".to_string()));
                            if rust_bridge.is_some() {
                                let mut lib_dirs = system_lib_dirs.clone();
                                lib_dirs.extend(rust_bridge.as_ref().into_iter().flat_map(|artifact| artifact.native_lib_paths.iter().cloned()));
                                linker::link_executable_with_lib_dirs(
                                    &inputs,
                                    std::path::Path::new(&out_path),
                                    &target,
                                    false,
                                    &lib_dirs,
                                )
                            } else {
                                let cache = link_cache();
                                linker::native::native_link_static_cached_in(
                                    &inputs,
                                    std::path::Path::new(&out_path),
                                    &linker::native::StaticOpts {
                                        entry: "_start".to_string(),
                                        icf: false,
                                        target: target.0.clone(),
                                        strip: false,
                                        lib_dirs: system_lib_dirs.clone(),
                                        runpath: Some(system_lib_dirs.iter().map(|d| d.display().to_string()).collect::<Vec<_>>().join(":")),
                                    },
                                    &cache,
                                    &link_sysroot,
                                )
                                .map(|_| ())
                            }
                        }
                    }
                }
            } else if release {
                let mut inputs = user_objects;
                inputs.extend(trampoline_inputs.iter().cloned());
                inputs.push(runtime_external_input(&resolved_runtime, &trampoline_runtime));
                inputs.extend(foreign_libs);
                let mut lib_dirs = system_lib_dirs.clone();
                lib_dirs.extend(rust_bridge.as_ref().into_iter().flat_map(|artifact| artifact.native_lib_paths.iter().cloned()));
                linker::link_executable_with_lib_dirs(
                    &inputs,
                    std::path::Path::new(&out_path),
                    &target,
                    true,
                    &lib_dirs,
                )
            } else {
                match linker::find_shared_runtime_dir().filter(|_| !pack_selected) {
                    Some(lib_dir) => {
                        let mut dyn_libs = vec!["runtime_native".to_string()];
                        dyn_libs.extend(system_lib_names.iter().cloned());
                        dyn_libs.extend(rust_bridge.as_ref().into_iter().flat_map(|artifact| artifact.native_libs.iter().cloned()));
                        let mut dyn_lib_dirs = system_lib_dirs.clone();
                        dyn_lib_dirs.extend(rust_bridge.as_ref().into_iter().flat_map(|artifact| artifact.native_lib_paths.iter().cloned()));
                        let mut dyn_objects = user_objects;
                        dyn_objects.extend(trampoline_inputs.iter().cloned());
                        dyn_objects.extend(bundled_archives);
                        linker::link_executable_dynamic(
                            &dyn_objects,
                            std::path::Path::new(&out_path),
                            &target,
                            &linker::DynLink {
                                lib_dir,
                                lib_dirs: dyn_lib_dirs,
                                libs: dyn_libs,
                            },
                        )
                    }
                    None => {
                        let mut inputs = user_objects;
                        inputs.extend(trampoline_inputs.iter().cloned());
                        inputs.push(runtime_external_input(&resolved_runtime, &trampoline_runtime));
                        inputs.extend(foreign_libs);
                        inputs.extend(rust_bridge.as_ref().into_iter().flat_map(|artifact| artifact.native_libs.iter().map(|lib| linker::LinkInput::Lib(lib.clone()))));
                        let mut lib_dirs = system_lib_dirs.clone();
                        lib_dirs.extend(rust_bridge.as_ref().into_iter().flat_map(|artifact| artifact.native_lib_paths.iter().cloned()));
                        linker::link_executable_with_lib_dirs(
                            &inputs,
                            std::path::Path::new(&out_path),
                            &target,
                            false,
                            &lib_dirs,
                        )
                    }
                }
            };
            drop(link_ticker);
            if let Ok(mut ui) = live.lock() {
                ui.finish();
            }
            if let Err(e) = link_result {
                match &e {
                    linker::LinkError::Pack(_) => eprintln!(
                        "{}",
                        diagnostics::Diagnostic::new(diagnostics::Code::E124, e.to_string())
                    ),
                    linker::LinkError::Unsupported(_) => eprintln!(
                        "{}",
                        diagnostics::Diagnostic::new(diagnostics::Code::E108, e.to_string())
                    ),
                    _ => eprintln!("error: {e}"),
                }
                std::process::exit(1);
            }
            if let Some((stamp, inputs_path, key)) = pending_stamp {
                if let Err(e) = std::fs::write(&stamp, format!("{key}\n")) {
                    eprintln!("warning: cannot write {}: {e}", stamp.display());
                }
                if !write_fingerprint_inputs(&inputs_path, &key, &bundled_paths) {
                    eprintln!("warning: cannot write {}", inputs_path.display());
                }
            }
            let link_ms = link_start.elapsed().as_secs_f64() * 1000.0;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let perms = std::fs::Permissions::from_mode(0o755);
                if let Err(e) = std::fs::set_permissions(&out_path, perms) {
                    eprintln!("error: chmod {out_path}: {e}");
                    std::process::exit(1);
                }
            }
            if seal_mode_now != SealMode::Off
                && !fix
                && deny.is_empty()
                && !show_notes
                && scope_root == root
                && !expand_macros
                && !time_passes
                && trace.is_none()
                && let Some(scalars) = seal_scalars_now(
                    release,
                    opt_level,
                    debug,
                    cfg.jobs,
                    cfg.memory_cap,
                    prefer,
                    &entry,
                    target_triple.as_deref(),
                    cfg.bench_harness.as_deref(),
                    cfg.cpu_versions.as_str(),
                    effective,
                    &resolved.fingerprint(),
                )
                && let Some(collect) = collect_seal_inputs(
                    &root,
                    &input,
                    &bundled_paths,
                    resolved_pack.as_ref().map(|p| p.path.as_path()),
                    sysroot::Sysroot::discover(None).root(),
                    std::path::Path::new(&out_path),
                )
            {
                let stamp = match std::path::Path::new(&out_path)
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                {
                    Some(stem) => std::path::Path::new(&out_path)
                        .with_file_name(format!("{stem}.fingerprint")),
                    None => std::path::Path::new(&out_path).with_file_name(".fingerprint"),
                };
                let key = std::fs::read_to_string(&stamp)
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                let data = SealData {
                    settled: 0,
                    key,
                    scalars,
                    files: collect.files,
                    trees: collect.trees,
                    absent: collect.absent,
                    pack_digest: resolved_pack
                        .as_ref()
                        .and_then(|p| p.digest.clone()),
                    pack_path: resolved_pack.as_ref().map(|p| p.path.clone()),
                    runtime_sha: resolved_runtime.sha256.clone(),
                    runtime_abi: resolved_runtime.abi,
                };
                let seal_path = seal_path_for(std::path::Path::new(&out_path));
                if !write_seal(&seal_path, &data) {
                    eprintln!("warning: cannot write {}", seal_path.display());
                }
            }
            let total_ms = wall.elapsed().as_secs_f64() * 1000.0;
            let size = std::fs::metadata(&out_path).map(|m| m.len()).unwrap_or(0);
            let mut steps: Vec<cli::telemetry::BusStep> = built
                .stages
                .iter()
                .map(|(name, ms)| cli::telemetry::BusStep {
                    detail: bus_detail(name).to_string(),
                    name: bus_name(name).to_string(),
                    duration_ms: *ms,
                })
                .collect();
            steps.push(cli::telemetry::BusStep {
                name: "link".to_string(),
                detail: if release {
                    "stripped executable link".to_string()
                } else {
                    "executable link".to_string()
                },
                duration_ms: link_ms,
            });
            let mode = if release { "release" } else { "debug" };
            let title = format!(
                "build: {} [{mode}] ({})",
                cli::package_name_for(&input),
                effective
            );
            if quiet {
                println!("artifact: {out_path}");
                print_mesh_summary(&mesh_summary);
            } else {
                print!(
                    "{}",
                    cli::telemetry::render_bus(
                        &theme,
                        &title,
                        &steps,
                        &out_path,
                        size,
                        total_ms,
                        cli::telemetry::peak_mb(),
                    )
                );
                println!("artifact: {out_path}");
                print_mesh_summary(&mesh_summary);
            }
            super::cache::auto_gc_at_completion(
                &frontend::cache::global_cache_dir(),
                std::slice::from_ref(&root),
            );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_name_gate() {
        assert!(project_name_invalid(""));
        assert!(project_name_invalid(".."));
        assert!(project_name_invalid("a..b"));
        assert!(project_name_invalid("a/b"));
        assert!(project_name_invalid("/lead"));
        assert!(project_name_invalid("a\\b"));
        assert!(project_name_invalid("a\x07b"));
        assert!(project_name_invalid("a\nb"));
        assert!(project_name_invalid("@lonely"));
        assert!(project_name_invalid("@/noname"));
        assert!(!project_name_invalid("app"));
        assert!(!project_name_invalid("sample_project"));
        assert!(!project_name_invalid("my-app"));
        assert!(!project_name_invalid("@acme/widget"));
    }

    #[test]
    fn built_in_targets_validate() {
        for triple in sysroot::target::accepted_triples() {
            assert!(cli::validate_target(triple).is_ok(), "{triple}");
        }
        assert!(cli::validate_target("x86_64-pc-windows-msvc").is_err());
        assert!(cli::validate_target("riscv64gc-unknown-linux-gnu").is_err());
    }

    fn write_manifest(dir: &std::path::Path, name: &str, deps: &str) {
        let text = format!(
            "export default {{\n    project: {{\n        name: \"{name}\",\n        version: \"0.1.0\"\n    }}{deps}}}\n"
        );
        std::fs::write(dir.join("Project.config"), text).unwrap();
    }

    #[test]
    fn build_key_tracks_path_dep_sources() {
        let root = crate::scratch::dir("build");
        let dep = root.join("libs").join("mydep");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(dep.join("src")).unwrap();
        write_manifest(
            &root,
            "app",
            ",\n    dependencies: {\n        mydep: { path: \"libs/mydep\" }\n    }\n",
        );
        write_manifest(&dep, "mydep", "");
        let main = root.join("src").join("main.rnx");
        std::fs::write(&main, "fn Main(): Int {\n    return 0;\n}\n").unwrap();
        let dep_src = dep.join("src").join("lib.rnx");
        std::fs::write(&dep_src, "pub fn helper(): Int {\n    return 1;\n}\n").unwrap();
        let input = main.to_string_lossy().into_owned();
        let key_before = build_key(&input, &root, "Main", false, 1, None, false, 1, 0, frontend::native::NativePrefer::None, &[], None, runtime::archive::SHA256, runtime::archive::ABI, None, "fat", false);
        assert_eq!(key_before, build_key(&input, &root, "Main", false, 1, None, false, 1, 0, frontend::native::NativePrefer::None, &[], None, runtime::archive::SHA256, runtime::archive::ABI, None, "fat", false));
        std::fs::write(&dep_src, "pub fn helper(): Int {\n    return 2;\n}\n").unwrap();
        let key_after = build_key(&input, &root, "Main", false, 1, None, false, 1, 0, frontend::native::NativePrefer::None, &[], None, runtime::archive::SHA256, runtime::archive::ABI, None, "fat", false);
        assert_ne!(key_before, key_after);
    }

    #[test]
    fn fingerprint_inputs_round_trip_and_reject_garbage() {
        let dir = crate::scratch::dir("build-inputs");
        let stamp = dir.path().join("build").join("release").join("app.fingerprint");
        let inputs = fingerprint_inputs_path(&stamp);
        assert_eq!(
            inputs.file_name().unwrap().to_string_lossy(),
            "app.fingerprint-inputs"
        );
        std::fs::create_dir_all(inputs.parent().unwrap()).unwrap();
        let bundled = vec![
            std::path::PathBuf::from("/tmp/libs/liba.a"),
            std::path::PathBuf::from("/tmp/libs/libb.a"),
        ];
        assert!(write_fingerprint_inputs(&inputs, "abc123", &bundled));
        let (key, round_trip) = read_fingerprint_inputs(&inputs).unwrap();
        assert_eq!(key, "abc123");
        assert_eq!(round_trip, bundled);
        std::fs::write(&inputs, "not a fingerprint inputs file\nkey=abc123\n").unwrap();
        assert!(read_fingerprint_inputs(&inputs).is_none());
        std::fs::write(&inputs, "rnx-fingerprint-inputs v1\nkey=\n").unwrap();
        assert!(read_fingerprint_inputs(&inputs).is_none());
        assert!(!write_fingerprint_inputs(
            &inputs,
            "abc123",
            &[std::path::PathBuf::from("bad\npath.a")]
        ));
    }

    #[test]
    fn seal_mode_parsing() {
        assert_eq!(seal_mode_from(None), SealMode::Enforce);
        assert_eq!(seal_mode_from(Some("off")), SealMode::Off);
        assert_eq!(seal_mode_from(Some("0")), SealMode::Off);
        assert_eq!(seal_mode_from(Some(" SHADOW ")), SealMode::Shadow);
        assert_eq!(seal_mode_from(Some("enforce")), SealMode::Enforce);
        assert_eq!(seal_mode_from(Some("1")), SealMode::Enforce);
        assert_eq!(seal_mode_from(Some("bogus")), SealMode::Off);
    }

    #[test]
    fn seal_round_trip_and_stat_tamper() {
        let root = crate::scratch::dir("build-seal");
        std::fs::create_dir_all(root.path().join("src")).unwrap();
        write_manifest(&root.path(), "app", "");
        let main = root.path().join("src").join("main.rnx");
        std::fs::write(&main, "fn Main(): Int {\n    return 0;\n}\n").unwrap();
        let artifact = root.path().join("app");
        std::fs::write(&artifact, b"elf").unwrap();
        let input = main.to_string_lossy().into_owned();
        let collect = collect_seal_inputs(
            &root.path(),
            &input,
            &[],
            None,
            None,
            &artifact,
        )
        .unwrap();
        let scalars = vec![("release".to_string(), "false".to_string())];
        let data = SealData {
            settled: 2,
            key: "abc123".to_string(),
            scalars: scalars.clone(),
            files: collect.files,
            trees: collect.trees,
            absent: collect.absent,
            pack_digest: None,
            pack_path: None,
            runtime_sha: "sha".to_string(),
            runtime_abi: 1,
        };
        let seal_path = seal_path_for(&artifact);
        assert!(write_seal(&seal_path, &data));
        let round_trip = read_seal(&seal_path).unwrap();
        assert_eq!(round_trip.settled, 2);
        assert_eq!(round_trip.key, "abc123");
        assert_eq!(round_trip.scalars, scalars);
        assert!(!round_trip.files.is_empty());
        let check = seal_check(&artifact, &scalars);
        assert!(check.hit, "{}", check.reason);
        std::fs::write(&main, "fn Main(): Int {\n    return 1;\n}\n").unwrap();
        let check = seal_check(&artifact, &scalars);
        assert!(!check.hit);
        std::fs::write(&seal_path, "garbage\n").unwrap();
        assert!(read_seal(&seal_path).is_none());
        let check = seal_check(&artifact, &scalars);
        assert!(!check.hit);
    }

    #[cfg(unix)]
    #[test]
    fn seal_catches_preserved_mtime_rewrite_via_ctime() {
        let root = crate::scratch::dir("build-seal-ctime");
        std::fs::create_dir_all(root.path().join("src")).unwrap();
        write_manifest(&root.path(), "app", "");
        let main = root.path().join("src").join("main.rnx");
        std::fs::write(&main, "fn Main(): Int {\n    return 0;\n}\n").unwrap();
        let artifact = root.path().join("app");
        std::fs::write(&artifact, b"elf").unwrap();
        let input = main.to_string_lossy().into_owned();
        let collect = collect_seal_inputs(&root.path(), &input, &[], None, None, &artifact).unwrap();
        let scalars = vec![("release".to_string(), "false".to_string())];
        let data = SealData {
            settled: 2,
            key: "abc123".to_string(),
            scalars: scalars.clone(),
            files: collect.files,
            trees: collect.trees,
            absent: collect.absent,
            pack_digest: None,
            pack_path: None,
            runtime_sha: "sha".to_string(),
            runtime_abi: 1,
        };
        let seal_path = seal_path_for(&artifact);
        assert!(write_seal(&seal_path, &data));
        assert!(seal_check(&artifact, &scalars).hit);
        let recorded = seal_stat_of(&main).unwrap();
        std::fs::write(&main, "fn Main(): Int {\n    return 9;\n}\n").unwrap();
        let when = std::time::UNIX_EPOCH
            + std::time::Duration::new(recorded.1, recorded.2 as u32);
        std::fs::File::open(&main).unwrap().set_modified(when).unwrap();
        let after = seal_stat_of(&main).unwrap();
        assert_eq!(after.0, recorded.0);
        assert_eq!((after.1, after.2), (recorded.1, recorded.2));
        assert_ne!((after.3, after.4), (recorded.3, recorded.4));
        assert!(!seal_check(&artifact, &scalars).hit);
    }

    #[test]
    fn seal_bump_caps_at_two_and_ignores_missing() {
        let root = crate::scratch::dir("build-seal-bump");
        let artifact = root.path().join("app");
        std::fs::write(&artifact, b"elf").unwrap();
        assert!(!bump_seal(&artifact));
        let seal_path = seal_path_for(&artifact);
        let data = SealData {
            settled: 0,
            key: "k".to_string(),
            scalars: Vec::new(),
            files: Vec::new(),
            trees: Vec::new(),
            absent: Vec::new(),
            pack_digest: None,
            pack_path: None,
            runtime_sha: "s".to_string(),
            runtime_abi: 1,
        };
        assert!(write_seal(&seal_path, &data));
        assert!(bump_seal(&artifact));
        assert_eq!(read_seal(&seal_path).unwrap().settled, 1);
        assert!(bump_seal(&artifact));
        assert!(bump_seal(&artifact));
        assert_eq!(read_seal(&seal_path).unwrap().settled, 2);
    }

    #[test]
    fn build_startup_registration_skips_temp_project_roots() {
        let global = crate::scratch::dir("build-reg-global");
        let temp_root = crate::scratch::dir("build-reg-project");
        assert!(!frontend::cache::register_project_root(
            &global,
            &temp_root,
            None,
            frontend::cache::unix_now_secs(),
        ));
        assert!(frontend::cache::read_project_registry(&global).is_empty());
        let real_root = std::path::Path::new("/home/someone/build-project");
        assert!(frontend::cache::register_project_root(
            &global,
            real_root,
            None,
            1000,
        ));
        let records = frontend::cache::read_project_registry(&global);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].root, real_root);
    }
}

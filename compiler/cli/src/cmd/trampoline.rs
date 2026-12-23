pub(super) const COVERED: &[&str] = &[
    "rnx_io_is_tty",
    "rnx_io_winsize",
    "rnx_io_read_line",
    "rnx_io_set_raw",
    "rnx_net_listener_bind_reuseport",
];

pub(super) const STAGEB_COVERED: &[&str] = &[
    "rnx_fs_mmap",
    "rnx_fs_mmap_err",
    "rnx_fs_mmap_anon",
    "rnx_fs_mmap_anon_err",
    "rnx_fs_mmap_addr",
    "rnx_fs_mmap_len",
    "rnx_fs_mmap_flush",
    "rnx_fs_mmap_close",
];

pub(super) const LOWERING_COVERED: &[&str] = &[
    "rnx_fs_exists",
    "rnx_fs_is_file",
    "rnx_fs_is_dir",
    "rnx_fs_stat_err",
    "rnx_fs_stat",
    "rnx_fs_read_text",
    "rnx_fs_read_text_err",
    "rnx_fs_read_bytes",
    "rnx_fs_read_bytes_err",
    "rnx_fs_write_text",
    "rnx_fs_write_text_err",
    "rnx_fs_write_bytes",
    "rnx_fs_write_bytes_err",
    "rnx_fs_truncate_err",
    "rnx_fs_fsync_err",
    "rnx_fs_chmod_err",
    "rnx_fs_mkdir_err",
    "rnx_fs_remove",
    "rnx_fs_remove_err",
    "rnx_fs_remove_all",
    "rnx_fs_remove_all_err",
    "rnx_fs_copy_err",
    "rnx_fs_rename_err",
    "rnx_fs_move_err",
    "rnx_fs_symlink_err",
    "rnx_fs_canonicalize",
    "rnx_fs_canonicalize_err",
    "rnx_fs_read_link",
    "rnx_fs_read_link_err",
    "rnx_fs_read_dir",
    "rnx_fs_read_dir_err",
    "rnx_fs_glob",
    "rnx_fs_glob_err",
    "rnx_clock_monotonic_nanos",
    "rnx_clock_wall_ms",
    "rnx_env_get",
    "rnx_env_has",
    "rnx_sleep_nanos",
    "rnx_print_str",
    "rnx_print_i64",
    "rnx_print_val",
    "rnx_fs_pool_depth",
    "rnx_io_pretty",
    "rnx_file_open",
    "rnx_file_close",
    "rnx_file_flush",
    "rnx_file_seek",
    "rnx_file_tell",
    "rnx_file_lock",
    "rnx_file_unlock",
    "rnx_file_lock_err",
    "rnx_file_read_text",
    "rnx_file_read_text_err",
    "rnx_file_write_text",
    "rnx_file_read_bytes",
    "rnx_file_write_bytes",
    "rnx_file_from_handle",
    "rnx_net_listener_bind",
    "rnx_net_connect_start",
    "rnx_dns_lookup_start",
    "__rnx_reactor_bind_connect",
    "__rnx_reactor_bind_recv",
    "__rnx_reactor_bind_send",
    "__rnx_reactor_bind_recv_buf",
    "__rnx_reactor_bind_send_buf",
    "__rnx_reactor_bind_dns",
    "rnx_net_connect_wait",
    "rnx_net_recv_or_wait",
    "rnx_net_send_or_wait",
    "rnx_net_send_buf",
    "rnx_net_recv_get",
    "rnx_net_recv_array",
    "rnx_net_close",
    "rnx_net_error_text",
    "rnx_net_take_error",
    "rnx_net_listener_port",
    "rnx_net_listener_close",
    "rnx_dns_lookup_get",
    "rnx_dns_lookup_error",
    "rnx_net_listener_accept_wait",
    "rnx_dns_lookup_wait",
];

pub(super) const SOURCE_REL: &str = "runtime/trampoline_direct.rnx";
pub(super) const STAGEB_SOURCE_REL: &str = "runtime/trampoline_stageb.rnx";
pub(super) const LOWERING_SOURCE_REL: &str = "runtime/trampoline_lowering.rnx";

fn import_local_name(line: &str) -> Option<String> {
    let body = line.trim().trim_end_matches(',').trim();
    let body = body.strip_prefix("fn ")?;
    if let Some((_, alias)) = body.split_once(" as ") {
        return Some(alias.trim().to_string());
    }
    let end = body.find('(')?;
    Some(body[..end].trim().to_string())
}

fn export_name(header: &str) -> Option<String> {
    let rest = header.strip_prefix("export fn ")?;
    let end = rest.find('(')?;
    Some(rest[..end].trim().to_string())
}

pub(super) fn filter_source(source: &str) -> Result<String, diagnostics::Diagnostic> {
    filter_source_with(source, COVERED)
}

pub(super) fn filter_stageb_source(source: &str) -> Result<String, diagnostics::Diagnostic> {
    filter_source_with(source, STAGEB_COVERED)
}

pub(super) fn filter_lowering_source(source: &str) -> Result<String, diagnostics::Diagnostic> {
    filter_source_with(source, LOWERING_COVERED)
}

fn filter_source_with(source: &str, covered: &[&str]) -> Result<String, diagnostics::Diagnostic> {
    let err = |message: String| diagnostics::Diagnostic::new(diagnostics::Code::E108, message);
    let lines: Vec<&str> = source.lines().collect();
    let import_start = lines
        .iter()
        .position(|l| l.starts_with("import {"))
        .ok_or_else(|| err("trampoline source has no native import block".to_string()))?;
    let import_end = lines[import_start..]
        .iter()
        .position(|l| l.contains("from native"))
        .map(|i| import_start + i)
        .ok_or_else(|| err("trampoline import block is not terminated".to_string()))?;
    let import_lines: Vec<&str> = lines[import_start + 1..import_end]
        .iter()
        .copied()
        .filter(|l| !l.trim().is_empty())
        .collect();

    let mut items: Vec<String> = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    let mut depth: i32 = 0;
    for line in &lines[import_end + 1..] {
        if current.is_empty() && line.trim().is_empty() {
            continue;
        }
        current.push(line);
        depth += line.matches('{').count() as i32 - line.matches('}').count() as i32;
        if depth == 0 && !current.is_empty() {
            items.push(current.join("\n"));
            current.clear();
        }
    }
    if !current.is_empty() {
        return Err(err("trampoline source ends inside an item".to_string()));
    }

    let mut kept: Vec<String> = Vec::new();
    let mut found: Vec<String> = Vec::new();
    for item in &items {
        let header = item.lines().next().unwrap_or_default();
        if let Some(name) = export_name(header) {
            if covered.contains(&name.as_str()) {
                found.push(name);
                kept.push(item.clone());
            }
        } else {
            kept.push(item.clone());
        }
    }
    for name in covered {
        if !found.iter().any(|f| f == name) {
            return Err(err(format!(
                "trampoline source is missing covered export `{name}`"
            )));
        }
    }

    let kept_text = kept.join("\n");
    let mut out = String::new();
    let used_imports: Vec<&str> = import_lines
        .iter()
        .copied()
        .filter(|line| import_local_name(line).is_some_and(|name| kept_text.contains(&name)))
        .collect();
    if !used_imports.is_empty() {
        out.push_str("import {\n");
        for line in &used_imports {
            out.push_str(line.trim());
            if !line.trim_end().ends_with(',') {
                out.push(',');
            }
            out.push('\n');
        }
        out.push_str("} from native \"c\";\n\n");
    }
    out.push_str(&kept.join("\n\n"));
    out.push('\n');
    Ok(out)
}

fn elf_defined_symbols(member: &[u8]) -> Vec<(usize, String, u8)> {
    let mut out = Vec::new();
    let u16_at = |off: usize| -> Option<u16> {
        member
            .get(off..off + 2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
    };
    let u32_at = |off: usize| -> Option<u32> {
        member
            .get(off..off + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let u64_at = |off: usize| -> Option<u64> {
        member
            .get(off..off + 8)
            .map(|b| u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
    };
    let Some(shoff) = u64_at(0x28) else {
        return out;
    };
    let Some(shentsize) = u16_at(0x3a) else {
        return out;
    };
    let Some(shnum) = u16_at(0x3c) else {
        return out;
    };
    if shentsize < 64 || shnum == 0 {
        return out;
    }
    for section in 0..shnum as usize {
        let base = shoff as usize + section * shentsize as usize;
        let Some(sh_type) = u32_at(base + 4) else {
            continue;
        };
        if sh_type != 2 {
            continue;
        }
        let (Some(sym_off), Some(sym_size), Some(sym_entsize), Some(link)) = (
            u64_at(base + 24),
            u64_at(base + 32),
            u64_at(base + 56),
            u32_at(base + 40),
        ) else {
            continue;
        };
        if sym_entsize < 24 {
            continue;
        }
        let str_base = shoff as usize + link as usize * shentsize as usize;
        let (Some(str_off), Some(str_size)) = (u64_at(str_base + 24), u64_at(str_base + 32)) else {
            continue;
        };
        let strtab = member
            .get(str_off as usize..(str_off + str_size) as usize)
            .unwrap_or(&[]);
        let count = sym_size / sym_entsize;
        for i in 0..count {
            let at = sym_off as usize + i as usize * sym_entsize as usize;
            let (Some(st_name), Some(st_info), Some(st_shndx)) =
                (u32_at(at), member.get(at + 4).copied(), u16_at(at + 6))
            else {
                continue;
            };
            if st_shndx == 0 || st_name as usize >= strtab.len() {
                continue;
            }
            let rest = &strtab[st_name as usize..];
            let end = rest.iter().position(|b| *b == 0).unwrap_or(rest.len());
            let name = String::from_utf8_lossy(&rest[..end]).into_owned();
            out.push((at + 4, name, st_info));
        }
    }
    out
}

pub(super) fn weaken_runtime_archive(bytes: &[u8]) -> Result<Vec<u8>, diagnostics::Diagnostic> {
    let err = |message: String| diagnostics::Diagnostic::new(diagnostics::Code::E108, message);
    if !bytes.starts_with(b"!<arch>\n") {
        return Err(err("runtime archive is not an ar archive".to_string()));
    }
    let mut out = bytes.to_vec();
    let mut patched = 0usize;
    let mut off = 8usize;
    while off + 60 <= out.len() {
        let header = out[off..off + 60].to_vec();
        if &header[58..60] != b"`\n" {
            return Err(err(format!(
                "runtime archive member at {off} has a bad header"
            )));
        }
        let size_text = String::from_utf8_lossy(&header[48..58]);
        let size: usize = size_text
            .trim()
            .parse()
            .map_err(|_| err(format!("runtime archive member at {off} has a bad size")))?;
        let name = String::from_utf8_lossy(&header[0..16]).trim().to_string();
        let data_start = off + 60;
        let data_end = data_start
            .checked_add(size)
            .filter(|e| *e <= out.len())
            .ok_or_else(|| err(format!("runtime archive member at {off} is out of range")))?;
        let name_prefix = if let Some(rest) = name.strip_prefix("#1/") {
            rest.trim().parse::<usize>().unwrap_or(0)
        } else {
            0
        };
        let member_start = data_start + name_prefix;
        if member_start < data_end && out[member_start..].starts_with(b"\x7fELF") {
            let spots: Vec<usize> = elf_defined_symbols(&out[member_start..data_end])
                .iter()
                .filter(|(_, name, info)| {
                    (COVERED.contains(&name.as_str())
                        || STAGEB_COVERED.contains(&name.as_str())
                        || LOWERING_COVERED.contains(&name.as_str()))
                        && (*info >> 4) == 1
                })
                .map(|(at, _, _)| member_start + *at)
                .collect();
            for at in spots {
                out[at] = (2 << 4) | (out[at] & 0x0f);
                patched += 1;
            }
        }
        off = data_end + (size % 2);
    }
    if patched == 0 {
        return Err(err(
            "runtime archive defines none of the covered symbols; refusing to link the trampoline archive against it"
                .to_string(),
        ));
    }
    Ok(out)
}

pub(super) fn build_object(
    root: &std::path::Path,
    release: bool,
    opt_level: u8,
    compile_target: Option<&str>,
    cfg: &cli::CompileConfig,
) -> Result<Vec<Vec<u8>>, diagnostics::Diagnostic> {
    let direct = build_one(
        root,
        release,
        opt_level,
        compile_target,
        cfg,
        SOURCE_REL,
        "trampoline_direct.rnx",
        filter_source,
    )?;
    let stageb = build_one(
        root,
        release,
        opt_level,
        compile_target,
        cfg,
        STAGEB_SOURCE_REL,
        "trampoline_stageb.rnx",
        filter_stageb_source,
    )?;
    let lowering = build_one(
        root,
        release,
        opt_level,
        compile_target,
        cfg,
        LOWERING_SOURCE_REL,
        "trampoline_lowering.rnx",
        filter_lowering_source,
    )?;
    Ok(vec![direct, stageb, lowering])
}

fn build_one(
    root: &std::path::Path,
    release: bool,
    opt_level: u8,
    compile_target: Option<&str>,
    cfg: &cli::CompileConfig,
    source_rel: &str,
    out_name: &str,
    filter: fn(&str) -> Result<String, diagnostics::Diagnostic>,
) -> Result<Vec<u8>, diagnostics::Diagnostic> {
    let err = |message: String| diagnostics::Diagnostic::new(diagnostics::Code::E108, message);
    let source = cli::host_exec::embedded_source(source_rel)
        .ok_or_else(|| err(format!("embedded `{source_rel}` is missing")))?;
    let filtered = filter(source)?;
    let dir = frontend::cache::project_cache_dir(root).join("trampoline");
    std::fs::create_dir_all(&dir).map_err(|e| {
        err(format!(
            "cannot create trampoline cache `{}`: {e}",
            dir.display()
        ))
    })?;
    let path = dir.join(out_name);
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    if existing != filtered {
        std::fs::write(&path, &filtered)
            .map_err(|e| err(format!("cannot write `{}`: {e}", path.display())))?;
    }
    let mut lib_cfg = cfg.clone();
    lib_cfg.cpu_versions = llvm::codegen::CpuVersions::Baseline;
    let built = cli::build_lib_files_cfg_failure(
        &path.to_string_lossy(),
        release,
        opt_level,
        compile_target,
        "",
        &lib_cfg,
    )
    .map_err(|failure| {
        err(format!(
            "trampoline archive build failed: {}",
            failure
                .diags
                .iter()
                .map(|d| d.message.as_str())
                .collect::<Vec<_>>()
                .join("; ")
        ))
    })?;
    Ok(built.object)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "//! header\nimport {\n    fn isatty(fd: Int): Int,\n    fn kill(pid: Int, sig: Int): Int as cKill\n} from native \"c\";\n\nfn helper(): Int {\n    return 1;\n}\n\nexport fn kill(pid: Int, sig: Int): Int {\n    unsafe {\n        return cKill(pid, sig);\n    }\n}\n\nexport fn rnx_io_is_tty(fd: Int): Bool {\n    unsafe {\n        return isatty(fd) == 1;\n    }\n}\n\nexport fn rnx_io_winsize(): Int {\n    return helper();\n}\n\nexport fn rnx_io_read_line(): Int {\n    return helper();\n}\n\nexport fn rnx_io_set_raw(fd: Int, enabled: Int): Int {\n    return helper();\n}\n\nexport fn rnx_net_listener_bind_reuseport(host: Int, host_len: Int, port: Int): Int {\n    return helper();\n}\n\nexport fn rnx_process_kill(handle: Int, sig: Int): Int {\n    unsafe {\n        return cKill(handle, sig);\n    }\n}\n";

    #[test]
    fn filter_keeps_covered_and_helpers_only() {
        let out = filter_source(SAMPLE).expect("filter sample");
        for name in COVERED {
            assert!(
                out.contains(&format!("export fn {name}(")),
                "{name} missing"
            );
        }
        assert!(out.contains("fn helper()"));
        assert!(!out.contains("export fn kill("));
        assert!(!out.contains("export fn rnx_process_kill("));
        assert!(!out.contains("cKill"));
        assert!(out.contains("fn isatty("));
    }

    #[test]
    fn filter_is_deterministic() {
        let a = filter_source(SAMPLE).expect("first");
        let b = filter_source(SAMPLE).expect("second");
        assert_eq!(a, b);
    }

    #[test]
    fn filter_rejects_missing_covered_export() {
        let broken = SAMPLE.replace("export fn rnx_io_is_tty", "export fn rnx_io_is_tty_renamed");
        let result = filter_source(&broken);
        assert!(result.is_err());
    }

    #[test]
    fn weaken_runtime_archive_weakens_covered_definitions() {
        let patched = weaken_runtime_archive(runtime::archive::BYTES).expect("weaken archive");
        assert_eq!(patched.len(), runtime::archive::BYTES.len());
        assert_ne!(patched, runtime::archive::BYTES);
        let mut seen: Vec<String> = Vec::new();
        let mut off = 8usize;
        while off + 60 <= patched.len() {
            let size: usize = String::from_utf8_lossy(&patched[off + 48..off + 58])
                .trim()
                .parse()
                .unwrap_or(0);
            let data_start = off + 60;
            let data_end = data_start + size;
            if patched[data_start..].starts_with(b"\x7fELF") {
                for (_, name, info) in elf_defined_symbols(&patched[data_start..data_end]) {
                    if COVERED.contains(&name.as_str())
                        || STAGEB_COVERED.contains(&name.as_str())
                        || LOWERING_COVERED.contains(&name.as_str())
                    {
                        assert_eq!(info >> 4, 2, "{name} stays weak");
                        if !seen.contains(&name) {
                            seen.push(name);
                        }
                    }
                }
            }
            off = data_end + (size % 2);
        }
        for name in COVERED {
            assert!(seen.contains(&name.to_string()), "{name} weakened");
        }
        for name in STAGEB_COVERED {
            assert!(seen.contains(&name.to_string()), "{name} weakened");
        }
        for name in LOWERING_COVERED {
            assert!(seen.contains(&name.to_string()), "{name} weakened");
        }
    }

    #[test]
    fn weaken_rejects_non_archive() {
        assert!(weaken_runtime_archive(b"not an archive").is_err());
    }

    #[test]
    fn embedded_trampoline_filters_to_covered_set() {
        let source = cli::host_exec::embedded_source(SOURCE_REL).expect("embedded source");
        let out = filter_source(source).expect("filter embedded");
        for name in COVERED {
            assert!(
                out.contains(&format!("export fn {name}(")),
                "{name} missing"
            );
        }
        for name in ["kill", "longjmp", "_longjmp", "rnx_process_kill"] {
            assert!(
                !out.contains(&format!("export fn {name}(")),
                "{name} must stay excluded"
            );
        }
        assert!(!out.contains("cKill"));
        assert!(!out.contains("cLongjmp"));
    }

    #[test]
    fn embedded_stageb_filters_to_covered_set() {
        let source =
            cli::host_exec::embedded_source(STAGEB_SOURCE_REL).expect("embedded stageb source");
        let out = filter_stageb_source(source).expect("filter embedded stageb");
        for name in STAGEB_COVERED {
            assert!(
                out.contains(&format!("export fn {name}(")),
                "{name} missing"
            );
        }
        for name in [
            "__rnx_check_protected_write",
            "__rnx_is_protected_path",
            "rnx_export_pop",
            "rnx_string_from_utf8",
        ] {
            assert!(
                out.contains(&format!("fn {name}(")),
                "{name} import must survive filtering"
            );
        }
        assert!(out.contains("export class StagebLiveTable"));
        assert!(!out.contains("export fn rnx_io_is_tty("));
    }

    #[test]
    fn embedded_lowering_filters_to_covered_set() {
        let source = cli::host_exec::embedded_source(LOWERING_SOURCE_REL)
            .expect("embedded lowering source");
        let out = filter_lowering_source(source).expect("filter embedded lowering");
        for name in LOWERING_COVERED {
            assert!(
                out.contains(&format!("export fn {name}(")),
                "{name} missing"
            );
        }
        for name in [
            "__rnx_check_protected_write",
            "__rnx_is_protected_path",
            "rnx_export_pop",
            "rnx_string_from_utf8",
        ] {
            assert!(
                out.contains(&format!("fn {name}(")),
                "{name} import must survive filtering"
            );
        }
        for name in ["lowerArrayNew", "lowerBytesAlloc"] {
            assert!(
                out.contains(&format!("as {name}")),
                "{name} aliased import must survive filtering"
            );
        }
        assert!(
            out.contains("fn __rnx_stdout_write_all("),
            "__rnx_stdout_write_all import must survive filtering"
        );
        for name in ["__rnx_tls_load", "__rnx_tls_store"] {
            assert!(
                out.contains(&format!("fn {name}(")),
                "{name} import must survive filtering"
            );
        }
        for name in [
            "__rnx_pretty_color_on",
            "__rnx_note_fields_desc",
            "__rnx_note_enum_desc",
            "__rnx_note_namespace_desc",
            "__rnx_heap_kind",
            "__rnx_any_box_addr",
            "__rnx_gmap_snapshot",
            "rnx_obj_class",
            "rnx_type_name",
            "rnx_any_release",
        ] {
            assert!(
                out.contains(&format!("fn {name}(")),
                "{name} import must survive filtering"
            );
        }
        assert!(
            out.contains("as lowerReleaseArray"),
            "lowerReleaseArray aliased import must survive filtering"
        );
        // The named connect arm runs pending_start plus
        // a single perform call; the inline job helpers
        // and their pending_fail/succeed imports are gone.
        for name in [
            "__rnx_reactor_pending_start",
            "__rnx_reactor_perform_pending_connect",
            "__rnx_dns_submit",
        ] {
            assert!(
                out.contains(&format!("fn {name}(")),
                "{name} import must survive filtering"
            );
        }
        for name in [
            "__rnx_reactor_pending_fail",
            "__rnx_reactor_pending_succeed",
        ] {
            assert!(
                !out.contains(&format!("fn {name}(")),
                "{name} import must stay filtered out"
            );
        }
        for name in [
            "__rnx_reactor_enqueue_bound",
            "__rnx_reactor_submit_park",
            "__rnx_reactor_direct_send_buf",
            "__rnx_sched_signal",
            "rnx_any_box",
        ] {
            assert!(
                out.contains(&format!("fn {name}(")),
                "{name} import must survive filtering"
            );
        }
        for name in [
            "__rnx_reactor_table_recv_get",
            "__rnx_reactor_table_recv_array",
            "__rnx_reactor_table_close",
            "__rnx_reactor_table_error_text",
            "__rnx_reactor_table_take_error",
            "__rnx_reactor_table_listener_port",
            "__rnx_reactor_table_listener_close",
            "__rnx_reactor_table_dns_get",
            "__rnx_reactor_table_dns_error",
        ] {
            assert!(
                out.contains(&format!("fn {name}(")),
                "{name} import must survive filtering"
            );
        }
        for name in ["__rnx_reactor_park_accept", "__rnx_reactor_park_dns"] {
            assert!(
                out.contains(&format!("fn {name}(")),
                "{name} import must survive filtering"
            );
        }
        for name in [
            "rnx_net_recv_get",
            "rnx_net_recv_array",
            "rnx_net_close",
            "rnx_net_error_text",
            "rnx_net_take_error",
            "rnx_net_listener_port",
            "rnx_net_listener_close",
            "rnx_dns_lookup_get",
            "rnx_dns_lookup_error",
            "rnx_net_listener_accept_wait",
            "rnx_dns_lookup_wait",
        ] {
            assert!(
                out.contains(&format!("export fn {name}(")),
                "{name} must survive filtering"
            );
        }
        // bind_dns is covered now that substrate
        // bind_existing kind 0 calls the internal impl
        // instead of the exported name, so its wrapper
        // and the bind_existing import survive.
        assert!(
            out.contains("fn __rnx_reactor_bind_existing("),
            "__rnx_reactor_bind_existing import must survive filtering"
        );
        assert!(
            out.contains("export fn __rnx_reactor_bind_dns("),
            "__rnx_reactor_bind_dns must survive filtering"
        );
        for name in [
            "dup",
            "lseek",
            "flock",
            "rnx_mutex_lock",
            "rnx_mutex_unlock",
            "rnx_panic",
        ] {
            assert!(
                out.contains(&format!("fn {name}(")),
                "{name} import must survive filtering"
            );
        }
        assert!(out.contains("export class LowerTable"));
        assert!(!out.contains("export fn rnx_fs_mmap("));
        assert!(!out.contains("export fn rnx_io_is_tty("));
    }

    #[test]
    fn filter_lowering_rejects_missing_covered_export() {
        let source = cli::host_exec::embedded_source(LOWERING_SOURCE_REL)
            .expect("embedded lowering source");
        let broken = source.replace(
            "export fn rnx_fs_truncate_err",
            "export fn rnx_fs_truncate_err_x",
        );
        assert!(filter_lowering_source(&broken).is_err());
    }

    #[test]
    fn map_covered_set_matches_cli_covered_set() {
        let source = cli::host_exec::embedded_source("runtime/lib.rnx").expect("embedded lib.rnx");
        let start = source
            .find("export class RtTrampolineMap")
            .expect("map class present");
        let rest = &source[start..];
        let all_start = rest.find("static fn all()").expect("map all present");
        let all_end = rest.find("static fn count()").expect("map count present");
        let mut map: Vec<&str> = Vec::new();
        let mut lowering: Vec<&str> = Vec::new();
        for line in rest[all_start..all_end].lines() {
            let Some(tail) = line.split("new RtTrampolineDecl(\"").nth(1) else {
                continue;
            };
            let mut fields = tail.split('"');
            let symbol = fields.next().expect("symbol field");
            let _sep = fields.next();
            let shape = fields.next().expect("shape field");
            map.push(symbol);
            if shape == "lowering" {
                lowering.push(symbol);
            }
        }
        assert_eq!(map.len(), 103, "map row count");
        assert_eq!(lowering.len(), 58, "lowering row count");
        let cli: std::collections::BTreeSet<&str> = COVERED
            .iter()
            .copied()
            .chain(STAGEB_COVERED.iter().copied())
            .chain(LOWERING_COVERED.iter().copied())
            .collect();
        assert_eq!(cli.len(), 94, "cli covered count");
        let map_set: std::collections::BTreeSet<&str> = map.iter().copied().collect();
        assert_eq!(map_set.len(), 103, "map symbols distinct");
        let only_cli: Vec<&&str> = cli.difference(&map_set).collect();
        assert!(only_cli.is_empty(), "cli-only names: {only_cli:?}");
        let only_map: Vec<&&str> = map_set.difference(&cli).collect();
        assert_eq!(
            only_map,
            vec![
                &"__rnx_reactor_bind_accept",
                &"__rnx_reactor_bind_handshake",
                &"__rnx_reactor_bind_tls_recv",
                &"__rnx_reactor_bind_tls_send",
                &"_longjmp",
                &"kill",
                &"longjmp",
                &"rnx_net_listener_accept_start",
                &"rnx_process_kill"
            ],
            "map rows outside the weaken filter"
        );
        for name in lowering {
            assert!(
                LOWERING_COVERED.contains(&name),
                "lowering row {name} missing from LOWERING_COVERED"
            );
        }
    }

    #[test]
    fn filter_stageb_rejects_missing_covered_export() {
        let source =
            cli::host_exec::embedded_source(STAGEB_SOURCE_REL).expect("embedded stageb source");
        let broken = source.replace(
            "export fn rnx_fs_mmap_flush",
            "export fn rnx_fs_mmap_flush_x",
        );
        assert!(filter_stageb_source(&broken).is_err());
    }
}

use crate::ast::{ImportClause, ImportDecl, ImportSource, ImportSpecifier, NativeFnSig, Param, Type};
use crate::capabilities::Sink;
use diagnostics::Span;

pub struct RuntimeDecl {
    pub name: &'static str,
    pub module: &'static str,
    pub params: &'static [&'static str],
    pub ret: &'static str,
    pub sinks: &'static [Sink],
}

pub const RUNTIME_MODULES: &[&str] = &[
    "alloc",
    "bytes",
    "core",
    "crypto",
    "dev",
    "env",
    "fs",
    "io",
    "json",
    "math",
    "net",
    "os",
    "process",
    "random",
    "regex",
    "sync",
    "testing",
    "time",
    "uefi",
    "wasi",
];

pub fn is_runtime_module(module: &str) -> bool {
    RUNTIME_MODULES.contains(&module)
}

const fn d(
    name: &'static str,
    module: &'static str,
    params: &'static [&'static str],
    ret: &'static str,
    sinks: &'static [Sink],
) -> RuntimeDecl {
    RuntimeDecl { name, module, params, ret, sinks }
}

pub fn lookup(name: &str) -> Option<&'static RuntimeDecl> {
    RUNTIME_TABLE.iter().find(|e| e.name == name)
}

pub fn is_runtime_symbol(name: &str) -> bool {
    lookup(name).is_some()
}

// CPU.has feature names in runtime bit-index order. Indices are
// append-only and must match the FEAT_* constants in
// compiler/runtime/src/native/common.rs exactly: the LIR intrinsic
// passes this index to __rnx_cpu_has, so a mismatch silently queries
// the wrong feature.
pub const CPU_FEATURES: &[(&str, i64)] = &[
    ("sse", 0),
    ("sse2", 1),
    ("sse3", 2),
    ("ssse3", 3),
    ("sse4.1", 4),
    ("sse4.2", 5),
    ("popcnt", 6),
    ("cmpxchg16b", 7),
    ("sahf", 8),
    ("avx", 9),
    ("avx-os", 10),
    ("xsave-os", 11),
    ("fma", 12),
    ("f16c", 13),
    ("movbe", 14),
    ("lzcnt", 15),
    ("bmi1", 16),
    ("bmi2", 17),
    ("avx2", 18),
    ("avx512f", 19),
    ("avx512dq", 20),
    ("avx512cd", 21),
    ("avx512bw", 22),
    ("avx512vl", 23),
    ("avx512-os", 24),
    ("aes", 25),
    ("sha", 26),
    ("tsc", 27),
    ("neon", 28),
    ("sve", 29),
    ("sve2", 30),
    ("fp", 31),
    ("crc", 32),
    ("lse", 33),
    ("sme", 34),
];

pub fn cpu_feature_index(name: &str) -> Option<i64> {
    CPU_FEATURES.iter().find(|(n, _)| *n == name).map(|(_, i)| *i)
}

fn manifest_ty(name: &str) -> Type {
    if let Some(inner) = name
        .strip_suffix('>')
        .and_then(|s| s.strip_prefix("Array<"))
    {
        Type {
            path: vec!["Array".into()],
            args: vec![manifest_ty(inner)],
            nullable: false,
            fn_sig: None,
            tuple: Vec::new(),
            union: Vec::new(),        }
    } else {
        Type::named(name)
    }
}

pub fn import_decl(symbol: &str) -> Option<crate::ast::Spanned<crate::ast::Decl>> {
    let decl = lookup(symbol)?;
    let params = decl
        .params
        .iter()
        .enumerate()
        .map(|(i, t)| Param {
            name: format!("p{i}").into(),
            span: Span { start: 0, end: 0 },
            ty: Some(manifest_ty(t)),
            default: None,
            promote: false,
            by_ref: false,
            by_mut: false,
        })
        .collect();
    let sig = NativeFnSig {
        name: symbol.into(),
        params,
        ret: Some(manifest_ty(decl.ret)),
        alias: None,
        receiver: None,
        template: None,
    };
    Some(crate::ast::Spanned {
        node: crate::ast::Decl::Import(ImportDecl {
            clause: ImportClause::Named(vec![ImportSpecifier {
                name: symbol.into(),
                alias: None,
                is_export: false,
                native_fn: Some(sig),
            }]),
            source: ImportSource::Runtime(decl.module.to_string()),
            source_span: Span { start: 0, end: 0 },
        }),
        span: Span { start: 0, end: 0 },
    })
}

pub fn ensure_import(module: &mut crate::ast::Module, symbol: &str) {
    for decl in module.decls.iter() {
        if let crate::ast::Decl::Import(d) = &decl.node
            && let ImportSource::Runtime(_) = &d.source
            && let ImportClause::Named(specs) = &d.clause
            && specs.iter().any(|s| {
                s.native_fn.as_ref().is_some_and(|sig| {
                    &*sig.name == symbol || sig.alias.as_deref() == Some(symbol)
                })
            })
        {
            return;
        }
    }
    if let Some(import) = import_decl(symbol) {
        let mut decls = module.decls.to_vec();
        decls.push(std::sync::Arc::new(import));
        module.decls = std::sync::Arc::from(decls);
    }
}

pub fn owner_hint(module: &str) -> String {
    if module == "core" {
        "the owning `@std/*` wrapper".to_string()
    } else {
        format!("the owning `@std/{module}` wrapper")
    }
}

const RUNTIME_TABLE: &[RuntimeDecl] = &[
    d("__rnx_any_box", "core", &["Int", "Any"], "Any", &[]),
    d("__rnx_any_release_box", "core", &["Any"], "Void", &[]),
    d("__rnx_any_retain", "core", &["Any"], "Void", &[]),
    d("__rnx_any_tag", "core", &["Any"], "Int", &[]),
    d("__rnx_any_to_str", "core", &["Any"], "String", &[]),
    d("__rnx_any_unbox", "core", &["Any"], "Any", &[]),
    d("__rnx_any_unbox_heap", "core", &["Any"], "Any", &[]),
    d("__rnx_array_len", "core", &["Array"], "Int", &[]),
    d("__rnx_array_pop", "core", &["Array", "Any"], "Any", &[]),
    d("__rnx_array_slice", "core", &["Array", "Int", "Int", "Int", "Int", "Int"], "Array", &[]),
    d("__rnx_asm_barrier", "core", &[], "Void", &[]),
    d("__rnx_asm_dmb", "core", &[], "Void", &[]),
    d("__rnx_asm_dsb", "core", &[], "Void", &[]),
    d("__rnx_asm_isb", "core", &[], "Void", &[]),
    d("__rnx_asm_pause", "core", &[], "Void", &[]),
    d("__rnx_asm_wait", "core", &[], "Void", &[]),
    d("__rnx_barrier_wait", "sync", &["Int", "Int"], "Bool", &[]),
    d("__rnx_black_box", "core", &["Any"], "Any", &[]),
    d("__rnx_bool_to_str", "core", &["Bool"], "String", &[]),
    d("__rnx_dev_tick", "dev", &[], "Int", &[]),
    d("__rnx_arena_alloc", "alloc", &["Int", "Int", "Int"], "Int", &[]),
    d("__rnx_arena_destroy", "alloc", &["Int"], "Void", &[]),
    d("__rnx_arena_global_reset", "alloc", &[], "Void", &[]),
    d("__rnx_arena_install_global", "alloc", &[], "Void", &[]),
    d("__rnx_arena_new", "alloc", &["Int"], "Int", &[]),
    d("__rnx_arena_reset", "alloc", &["Int"], "Void", &[]),
    d("__rnx_arena_generation", "alloc", &["Int"], "Int", &[]),
    d("__rnx_arena_track", "alloc", &["Int", "Int"], "Void", &[]),
    d("__rnx_arena_pop_tracked", "alloc", &["Int"], "Int", &[]),
    d("__rnx_bytes_alloc", "bytes", &["Int"], "Int", &[]),
    d("__rnx_bytes_cap", "bytes", &["Int"], "Int", &[]),
    d("__rnx_bytes_copy_within", "bytes", &["Int", "Int", "Int", "Int"], "Void", &[]),
    d("__rnx_bytes_from_array", "bytes", &["Array<Int>"], "Int", &[]),
    d("__rnx_bytes_data", "bytes", &["Int"], "Int", &[]),
    d("__rnx_bytes_to_array", "bytes", &["Int"], "Array<Int>", &[]),
    d("__rnx_bytes_free", "core", &["Int"], "Void", &[]),
    d("__rnx_bytes_len", "bytes", &["Int"], "Int", &[]),
    d("__rnx_bytes_read_f32be", "bytes", &["Int", "Int"], "Float", &[]),
    d("__rnx_bytes_read_f32le", "bytes", &["Int", "Int"], "Float", &[]),
    d("__rnx_bytes_read_f64be", "bytes", &["Int", "Int"], "Float", &[]),
    d("__rnx_bytes_read_f64le", "bytes", &["Int", "Int"], "Float", &[]),
    d("__rnx_bytes_read_i16be", "bytes", &["Int", "Int"], "Int", &[]),
    d("__rnx_bytes_read_i16le", "bytes", &["Int", "Int"], "Int", &[]),
    d("__rnx_bytes_read_i32be", "bytes", &["Int", "Int"], "Int", &[]),
    d("__rnx_bytes_read_i32le", "bytes", &["Int", "Int"], "Int", &[]),
    d("__rnx_bytes_read_i64be", "bytes", &["Int", "Int"], "Int", &[]),
    d("__rnx_bytes_read_i64le", "bytes", &["Int", "Int"], "Int", &[]),
    d("__rnx_bytes_read_i8", "bytes", &["Int", "Int"], "Int", &[]),
    d("__rnx_bytes_read_string", "bytes", &["Int", "Int", "Int"], "String", &[]),
    d("__rnx_bytes_read_u16be", "bytes", &["Int", "Int"], "Int", &[]),
    d("__rnx_bytes_read_u16le", "bytes", &["Int", "Int"], "Int", &[]),
    d("__rnx_bytes_read_u32be", "bytes", &["Int", "Int"], "Int", &[]),
    d("__rnx_bytes_read_u32le", "bytes", &["Int", "Int"], "Int", &[]),
    d("__rnx_bytes_read_u8", "bytes", &["Int", "Int"], "Int", &[]),
    d("__rnx_bytes_write_f32be", "bytes", &["Int", "Int", "Float"], "Void", &[]),
    d("__rnx_bytes_write_f32le", "bytes", &["Int", "Int", "Float"], "Void", &[]),
    d("__rnx_bytes_write_f64be", "bytes", &["Int", "Int", "Float"], "Void", &[]),
    d("__rnx_bytes_write_f64le", "bytes", &["Int", "Int", "Float"], "Void", &[]),
    d("__rnx_bytes_write_string", "bytes", &["Int", "Int", "String"], "Int", &[]),
    d("__rnx_bytes_write_u16be", "bytes", &["Int", "Int", "Int"], "Void", &[]),
    d("__rnx_bytes_write_u16le", "bytes", &["Int", "Int", "Int"], "Void", &[]),
    d("__rnx_bytes_write_u32be", "bytes", &["Int", "Int", "Int"], "Void", &[]),
    d("__rnx_bytes_write_u32le", "bytes", &["Int", "Int", "Int"], "Void", &[]),
    d("__rnx_bytes_write_u64be", "bytes", &["Int", "Int", "Int"], "Void", &[]),
    d("__rnx_bytes_write_u64le", "bytes", &["Int", "Int", "Int"], "Void", &[]),
    d("__rnx_bytes_write_u8", "bytes", &["Int", "Int", "Int"], "Void", &[]),
    d("__rnx_clock_mono", "time", &[], "Int", &[Sink::Clock]),
    d("__rnx_condvar_notify_all", "sync", &["Int"], "Void", &[]),
    d("__rnx_condvar_notify_one", "sync", &["Int"], "Void", &[]),
    d("__rnx_condvar_wait", "sync", &["Int", "Int"], "Void", &[]),
    d("__rnx_condvar_wait_timeout", "sync", &["Int", "Int", "Int"], "Bool", &[]),
    d("__rnx_cpuid", "core", &["Int", "Int", "Int"], "Int", &[]),
    d("__rnx_cr3_read", "core", &[], "Int", &[]),
    d("__rnx_cr3_write", "core", &["Int"], "Void", &[]),
    d("__rnx_crypto_aes_gcm_decrypt", "crypto", &["Int", "Int", "Int", "Int", "Int", "Int"], "Int", &[]),
    d("__rnx_crypto_aes_gcm_encrypt", "crypto", &["Int", "Int", "Int", "Int", "Int"], "Int", &[]),
    d("__rnx_crypto_ed25519_generate", "crypto", &[], "Int", &[]),
    d("__rnx_crypto_ed25519_public", "crypto", &["Int"], "Int", &[]),
    d("__rnx_crypto_ed25519_sign", "crypto", &["Int", "Int"], "Int", &[]),
    d("__rnx_crypto_ed25519_verify", "crypto", &["Int", "Int", "Int"], "Int", &[]),
    d("__rnx_crypto_random_u64", "random", &[], "Int", &[Sink::Random]),
    d("__rnx_cpu_features", "core", &[], "Int", &[]),
    d("__rnx_cpu_has", "core", &["Int"], "Int", &[]),
    d("__rnx_dc_cvac", "core", &["Int"], "Void", &[]),
    d("__rnx_debug_live_count", "testing", &[], "Int", &[]),
    d("__rnx_dns_lookup_error", "net", &["Int"], "String", &[]),
    d("__rnx_dns_lookup_get", "net", &["Int"], "String", &[]),
    d("__rnx_dns_lookup_start", "net", &["String"], "Int", &[Sink::NetResolveArg(0)]),
    d("__rnx_dns_lookup_wait", "net", &["Int"], "Int", &[]),
    d("__rnx_rdtsc", "core", &[], "Int", &[]),
    d("__rnx_reactor_bind_accept", "net", &["Int", "Int"], "Int", &[]),
    d("__rnx_reactor_bind_connect", "net", &["Int", "Int"], "Int", &[]),
    d("__rnx_reactor_bind_dns", "net", &["Int", "Int"], "Int", &[]),
    d("__rnx_reactor_bind_handshake", "net", &["Int", "Int"], "Int", &[]),
    d("__rnx_reactor_bind_recv", "net", &["Int", "Int", "Int"], "Int", &[]),
    d("__rnx_reactor_bind_recv_buf", "net", &["Int", "Int", "Int", "Int", "Int", "Int"], "Int", &[]),
    d("__rnx_reactor_bind_send", "net", &["Int", "Int", "Int"], "Int", &[]),
    d("__rnx_reactor_bind_send_buf", "net", &["Int", "Int", "Int", "Int", "Int", "Int"], "Int", &[]),
    d("__rnx_reactor_bind_tls_recv", "net", &["Int", "Int", "Int"], "Int", &[]),
    d("__rnx_reactor_bind_tls_send", "net", &["Int", "Int", "Int"], "Int", &[]),
    d("__rnx_reactor_cancel_task", "net", &["Int"], "Int", &[]),
    d("__rnx_env_args_count", "env", &[], "Int", &[]),
    d("__rnx_env_args_get", "env", &["Int"], "String", &[]),
    d("__rnx_env_cwd", "env", &[], "String", &[]),
    d("__rnx_env_exit", "env", &["Int"], "Void", &[]),
    d("__rnx_env_get", "env", &["String"], "String", &[Sink::EnvReadArg(0)]),
    d("__rnx_env_has", "env", &["String"], "Bool", &[Sink::EnvReadArg(0)]),
    d("__rnx_env_set", "env", &["String", "String"], "Void", &[]),
    d("__rnx_eq_any", "core", &["Any", "Any"], "Bool", &[]),
    d("__rnx_eq_any_str", "core", &["Any", "String"], "Bool", &[]),
    d("__rnx_error_class", "core", &["Any"], "Int", &[]),
    d("__rnx_error_release", "core", &["Int"], "Void", &[]),
    d("__rnx_error_set", "core", &["Int"], "Void", &[]),
    d("__rnx_error_str", "core", &["Any"], "String", &[]),
    d("__rnx_error_take", "core", &[], "Int", &[]),
    d("__rnx_error_unbox", "core", &["Any"], "Any", &[]),
    d("__rnx_file_close", "fs", &["Int"], "Void", &[]),
    d("__rnx_file_flush", "fs", &["Int"], "Void", &[]),
    d("__rnx_file_from_handle", "fs", &["Int", "Int", "Int"], "Int", &[Sink::TermReadWrite]),
    d("__rnx_file_open", "fs", &["String", "Int"], "Int", &[Sink::FsOpen]),
    d(
        "__rnx_file_read_bytes",
        "fs",
        &["Int", "Int", "Int", "Int"],
        "Int",
        &[Sink::FsReadArg(0)],
    ),
    d("__rnx_file_read_text", "fs", &["Int"], "String", &[Sink::FsReadArg(0)]),
    d("__rnx_file_read_text_err", "fs", &["Int"], "String", &[Sink::FsReadArg(0)]),
    d("__rnx_file_seek", "fs", &["Int", "Int"], "Int", &[]),
    d("__rnx_file_tell", "fs", &["Int"], "Int", &[]),
    d("__rnx_file_lock", "fs", &["Int", "Int"], "Int", &[]),
    d("__rnx_file_unlock", "fs", &["Int"], "Int", &[]),
    d("__rnx_file_lock_err", "fs", &["Int"], "String", &[]),
    d(
        "__rnx_file_write_bytes",
        "fs",
        &["Int", "Int", "Int", "Int"],
        "Int",
        &[Sink::FsWriteArg(0)],
    ),
    d("__rnx_file_write_text", "fs", &["Int", "String"], "Int", &[Sink::FsWriteArg(0)]),
    d("__rnx_float_fma", "math", &["Float", "Float", "Float"], "Float", &[]),
    d("__rnx_float_from_bits", "math", &["Int"], "Float", &[]),
    d("__rnx_float_nan", "math", &[], "Float", &[]),
    d("__rnx_float_to_bits", "math", &["Float"], "Int", &[]),
    d("__rnx_float_to_str", "core", &["Float"], "String", &[]),
    d("__rnx_float32_from_bits", "math", &["Int"], "Float32", &[]),
    d("__rnx_float32_to_bits", "math", &["Float32"], "Int", &[]),
    d("__rnx_float32_to_str", "core", &["Float32"], "String", &[]),
    d("__rnx_fs_chmod_err", "fs", &["String", "Int"], "String", &[Sink::FsWriteArg(0)]),
    d(
        "__rnx_fs_copy_err",
        "fs",
        &["String", "String", "Int"],
        "String",
        &[Sink::FsReadArg(0), Sink::FsWriteArg(1)],
    ),
    d("__rnx_fs_exists", "fs", &["String"], "Bool", &[Sink::FsReadArg(0)]),
    d("__rnx_fs_fsync_err", "fs", &["String"], "String", &[Sink::FsWriteArg(0)]),
    d("__rnx_fs_glob", "fs", &["String"], "Array<String>", &[Sink::FsReadDirArg(0)]),
    d("__rnx_fs_glob_err", "fs", &["String"], "String", &[Sink::FsReadDirArg(0)]),
    d("__rnx_fs_is_dir", "fs", &["String"], "Bool", &[Sink::FsReadArg(0)]),
    d("__rnx_fs_is_file", "fs", &["String"], "Bool", &[Sink::FsReadArg(0)]),
    d("__rnx_fs_mkdir_err", "fs", &["String", "Int"], "String", &[Sink::FsWriteArg(0)]),
    d("__rnx_fs_mmap", "fs", &["String", "Int"], "Int", &[Sink::FsOpen]),
    d("__rnx_fs_mmap_addr", "fs", &["Int"], "Int", &[]),
    d("__rnx_fs_mmap_anon", "fs", &["Int"], "Int", &[]),
    d("__rnx_fs_mmap_anon_err", "fs", &["Int"], "String", &[]),
    d("__rnx_fs_mmap_close", "fs", &["Int"], "Void", &[]),
    d("__rnx_fs_mmap_err", "fs", &["String", "Int"], "String", &[Sink::FsOpen]),
    d("__rnx_fs_mmap_flush", "fs", &["Int"], "Void", &[]),
    d("__rnx_fs_mmap_len", "fs", &["Int"], "Int", &[]),
    d(
        "__rnx_fs_move_err",
        "fs",
        &["String", "String"],
        "String",
        &[Sink::FsReadArg(0), Sink::FsWriteArg(1)],
    ),
    d("__rnx_fs_pool_depth", "fs", &["Int"], "Int", &[]),
    d("__rnx_fs_read_bytes", "fs", &["String"], "Int", &[Sink::FsReadArg(0)]),
    d("__rnx_fs_read_bytes_err", "fs", &["String"], "String", &[Sink::FsReadArg(0)]),
    d("__rnx_fs_read_dir", "fs", &["String"], "Array<String>", &[Sink::FsReadDirArg(0)]),
    d("__rnx_fs_read_dir_err", "fs", &["String"], "String", &[Sink::FsReadDirArg(0)]),
    d("__rnx_fs_read_link", "fs", &["String"], "String", &[Sink::FsReadArg(0)]),
    d("__rnx_fs_read_link_err", "fs", &["String"], "String", &[Sink::FsReadArg(0)]),
    d("__rnx_fs_canonicalize", "fs", &["String"], "String", &[Sink::FsReadArg(0)]),
    d("__rnx_fs_canonicalize_err", "fs", &["String"], "String", &[Sink::FsReadArg(0)]),
    d("__rnx_fs_read_text", "fs", &["String"], "String", &[Sink::FsReadArg(0)]),
    d("__rnx_fs_read_text_err", "fs", &["String"], "String", &[Sink::FsReadArg(0)]),
    d("__rnx_fs_remove", "fs", &["String"], "Bool", &[Sink::FsWriteArg(0)]),
    d("__rnx_fs_remove_all", "fs", &["String"], "Bool", &[Sink::FsWriteArg(0)]),
    d("__rnx_fs_remove_all_err", "fs", &["String"], "String", &[Sink::FsWriteArg(0)]),
    d("__rnx_fs_remove_err", "fs", &["String"], "String", &[Sink::FsWriteArg(0)]),
    d(
        "__rnx_fs_rename_err",
        "fs",
        &["String", "String"],
        "String",
        &[Sink::FsReadArg(0), Sink::FsWriteArg(1)],
    ),
    d("__rnx_fs_stat", "fs", &["String"], "Array<Int>", &[Sink::FsReadArg(0)]),
    d("__rnx_fs_stat_err", "fs", &["String"], "String", &[Sink::FsReadArg(0)]),
    d(
        "__rnx_fs_symlink_err",
        "fs",
        &["String", "String"],
        "String",
        &[Sink::FsReadArg(0), Sink::FsWriteArg(1)],
    ),
    d("__rnx_fs_truncate_err", "fs", &["String", "Int"], "String", &[Sink::FsWriteArg(0)]),
    d(
        "__rnx_fs_write_bytes",
        "fs",
        &["String", "Int", "Int"],
        "Int",
        &[Sink::FsWriteArg(0)],
    ),
    d(
        "__rnx_fs_write_bytes_err",
        "fs",
        &["String", "Int", "Int"],
        "String",
        &[Sink::FsWriteArg(0)],
    ),
    d("__rnx_fs_write_text", "fs", &["String", "String", "Int"], "Int", &[Sink::FsWriteArg(0)]),
    d(
        "__rnx_fs_write_text_err",
        "fs",
        &["String", "String", "Int"],
        "String",
        &[Sink::FsWriteArg(0)],
    ),
    d("__rnx_gmap_clear", "core", &["Int"], "Void", &[]),
    d("__rnx_gmap_delete", "core", &["Int", "Any"], "Bool", &[]),
    d("__rnx_gmap_free", "core", &["Int"], "Void", &[]),
    d("__rnx_gmap_get", "core", &["Int", "Any"], "Any", &[]),
    d("__rnx_gmap_has", "core", &["Int", "Any"], "Bool", &[]),
    d("__rnx_gmap_key_at", "core", &["Int", "Int"], "Any", &[]),
    d("__rnx_gmap_keys", "core", &["Int"], "Array<Any>", &[]),
    d("__rnx_gmap_len", "core", &["Int"], "Int", &[]),
    d("__rnx_gmap_new", "core", &[], "Int", &[]),
    d("__rnx_gmap_next_key", "core", &["Int", "Int"], "Int", &[]),
    d("__rnx_gmap_set", "core", &["Int", "Any", "Any"], "Void", &[]),
    d("__rnx_gmap_values", "core", &["Int"], "Array<Any>", &[]),
    d("__rnx_host_version", "core", &[], "String", &[]),
    d("__rnx_hw_disable", "core", &[], "Void", &[]),
    d("__rnx_hw_enable", "core", &[], "Void", &[]),
    d("__rnx_hw_enabled", "core", &[], "Int", &[]),
    d("__rnx_hw_end", "core", &["Int"], "Void", &[]),
    d("__rnx_hw_register", "core", &["Int", "Int"], "Int", &[]),
    d("__rnx_hw_register_code", "core", &["Int", "Int"], "Void", &[]),
    d("__rnx_ic_ivau", "core", &["Int"], "Void", &[]),
    d("__rnx_int_to_str", "core", &["Int"], "String", &[]),
    d("__rnx_invlpg", "core", &["Int"], "Void", &[]),
    d("__rnx_uint_to_str", "core", &["UInt"], "String", &[]),
    d("__rnx_io_is_tty", "io", &["Int"], "Bool", &[Sink::TermRead]),
    d(
        "__rnx_io_warn_missing_arg",
        "io",
        &[],
        "Void",
        &[Sink::TermWrite],
    ),
    d("__rnx_io_pretty", "io", &["Any", "Int"], "String", &[Sink::TermWrite]),
    d("__rnx_io_set_raw", "io", &["Int", "Int"], "String", &[Sink::TermRaw]),
    d("__rnx_io_read_line", "io", &[], "String", &[Sink::TermRead]),
    d("__rnx_io_winsize", "io", &[], "Array<Int>", &[Sink::TermRead]),
    d("__rnx_json_parse", "json", &["String"], "Any", &[]),
    d("__rnx_json_parse_err", "json", &["String"], "String", &[]),
    d("__rnx_json_parse_typed", "json", &["String", "String"], "Array", &[]),
    d("__rnx_json_stringify", "json", &["Any"], "String", &[]),
    d("__rnx_json_stringify_into", "json", &["Any", "Int", "Int"], "Int", &[]),
    d("__rnx_json_unwrap", "json", &["Int"], "Int", &[]),
    d("__rnx_regex_compile", "regex", &["String", "Int", "Int", "Int", "Int"], "Int", &[]),
    d("__rnx_regex_error", "regex", &[], "String", &[]),
    d("__rnx_regex_fail", "regex", &["String"], "Void", &[]),
    d("__rnx_regex_free", "regex", &["Int"], "Void", &[]),
    d("__rnx_regex_escape", "regex", &["String"], "String", &[]),
    d("__rnx_regex_is_match", "regex", &["Int", "String"], "Bool", &[]),
    d("__rnx_regex_capture_count", "regex", &["Int"], "Int", &[]),
    d("__rnx_regex_group_names", "regex", &["Int"], "Array<String>", &[]),
    d("__rnx_regex_group_index", "regex", &["Int", "String"], "Int", &[]),
    d("__rnx_regex_captures_spans", "regex", &["Int", "String", "Int"], "Array<Int>", &[]),
    d("__rnx_regex_capture_texts", "regex", &["Int", "String", "Int"], "Array<String>", &[]),
    d("__rnx_regex_replace", "regex", &["Int", "String", "String", "Int"], "String", &[]),
    d("__rnx_regex_split", "regex", &["Int", "String", "Int"], "Array<String>", &[]),
    d("__rnx_uefi_println", "uefi", &["Array"], "Void", &[Sink::TermWrite]),
    d("__rnx_uefi_write", "uefi", &["String"], "Void", &[Sink::TermWrite]),
    d("__rnx_wasi_println", "wasi", &["Array"], "Void", &[Sink::TermWrite]),
    d("__rnx_wasi_eprintln", "wasi", &["Array"], "Void", &[Sink::TermWrite]),
    d("__rnx_wasi_write", "wasi", &["String"], "Void", &[Sink::TermWrite]),
    d("__rnx_wasi_ewrite", "wasi", &["String"], "Void", &[Sink::TermWrite]),
    d("__rnx_map_clear", "core", &["Int"], "Void", &[]),
    d("__rnx_map_delete", "core", &["Int", "String"], "Bool", &[]),
    d("__rnx_map_get", "core", &["Int", "String"], "Int", &[]),
    d("__rnx_map_has", "core", &["Int", "String"], "Bool", &[]),
    d("__rnx_map_keys", "core", &["Int"], "Array<String>", &[]),
    d("__rnx_map_len", "core", &["Int"], "Int", &[]),
    d("__rnx_map_new", "core", &[], "Int", &[]),
    d("__rnx_map_set", "core", &["Int", "String", "Int"], "Void", &[]),
    d("__rnx_map_values", "core", &["Int"], "Array<Int>", &[]),
    d("__rnx_math_atan2", "math", &["Float", "Float"], "Float", &[]),
    d("__rnx_math_ceil", "math", &["Float"], "Float", &[]),
    d("__rnx_math_cos", "math", &["Float"], "Float", &[]),
    d("__rnx_math_floor", "math", &["Float"], "Float", &[]),
    d("__rnx_math_log", "math", &["Float"], "Float", &[]),
    d("__rnx_math_pow", "math", &["Float", "Float"], "Float", &[]),
    d("__rnx_math_round", "math", &["Float"], "Float", &[]),
    d("__rnx_math_sin", "math", &["Float"], "Float", &[]),
    d("__rnx_math_sqrt", "math", &["Float"], "Float", &[]),
    d("__rnx_math_tan", "math", &["Float"], "Float", &[]),
    d("__rnx_msr_read", "core", &["Int"], "Int", &[]),
    d("__rnx_msr_write", "core", &["Int", "Int"], "Void", &[]),
    d("__rnx_mutex_lock", "sync", &["Int"], "Void", &[]),
    d("__rnx_sync_evict", "sync", &["Int"], "Void", &[]),
    d("__rnx_mutex_try_lock", "sync", &["Int"], "Bool", &[]),
    d("__rnx_mutex_unlock", "sync", &["Int"], "Void", &[]),
    d("__rnx_net_close", "net", &["Int"], "Int", &[]),
    d("__rnx_net_connect_start", "net", &["String", "Int"], "Int", &[Sink::NetConnectArg(0, 1)]),
    d("__rnx_net_connect_wait", "net", &["Int"], "Int", &[]),
    d("__rnx_net_error_text", "net", &["Int"], "String", &[]),
    d("__rnx_net_listener_accept_start", "net", &["Int"], "Int", &[]),
    d("__rnx_net_listener_accept_wait", "net", &["Int"], "Int", &[]),
    d("__rnx_net_listener_bind", "net", &["String", "Int"], "Int", &[Sink::NetListenArg(0, 1)]),
    d("__rnx_net_listener_bind_reuseport", "net", &["String", "Int"], "Int", &[Sink::NetListenArg(0, 1)]),
    d("__rnx_net_listener_close", "net", &["Int"], "Int", &[]),
    d("__rnx_net_listener_port", "net", &["Int"], "Int", &[]),
    d("__rnx_net_recv_array", "net", &["Int", "Int"], "Array<Int>", &[]),
    d("__rnx_net_recv_get", "net", &["Int", "Int"], "Int", &[]),
    d("__rnx_net_recv_or_wait", "net", &["Int", "Int"], "Int", &[]),
    d("__rnx_net_send_buf", "net", &["Int", "Array<Int>"], "Int", &[]),
    d("__rnx_net_send_or_wait", "net", &["Int", "Int"], "Int", &[]),
    d("__rnx_net_take_error", "net", &["Int"], "Int", &[]),
    d("__rnx_note_type", "core", &["Any"], "Void", &[]),
    d("__rnx_obj_class", "core", &["Any"], "Int", &[]),
    d("__rnx_os_arch", "os", &[], "String", &[]),
    d("__rnx_os_cpu_count", "os", &[], "Int", &[]),
    d("__rnx_os_homedir", "os", &[], "String", &[]),
    d("__rnx_os_hostname", "os", &[], "String", &[]),
    d("__rnx_os_platform", "os", &[], "String", &[]),
    d("__rnx_os_tmpdir", "os", &[], "String", &[]),
    d("__rnx_os_uptime", "os", &[], "Float", &[]),
    d("__rnx_path_exists", "fs", &["String"], "Bool", &[Sink::FsReadArg(0)]),
    d("__rnx_path_remove", "fs", &["String"], "Bool", &[Sink::FsWriteArg(0)]),
    d("__rnx_pool_new", "sync", &["Int"], "Int", &[]),
    d("__rnx_port_in", "core", &["Int"], "Int", &[]),
    d("__rnx_port_out", "core", &["Int", "Int"], "Void", &[]),
    d("__rnx_prng_next", "random", &["Array<Int>"], "Int", &[]),
    d("__rnx_prng_seed", "random", &["Array<Int>", "Int"], "Void", &[]),
    d("__rnx_process_all_env_count", "process", &[], "Int", &[]),
    d("__rnx_process_all_env_get", "process", &["Int"], "String", &[Sink::EnvDump]),
    d("__rnx_process_chdir", "process", &["String"], "Int", &[]),
    d("__rnx_process_close_stdin", "process", &["Int"], "Void", &[]),
    d("__rnx_process_exit_code", "process", &["Int"], "Int", &[]),
    d("__rnx_process_forget", "process", &["Int"], "Void", &[]),
    d("__rnx_process_kill", "process", &["Int", "Int"], "Int", &[]),
    d("__rnx_process_pid", "process", &[], "Int", &[]),
    d("__rnx_process_pid_of", "process", &["Int"], "Int", &[]),
    d(
        "__rnx_process_read_stderr",
        "process",
        &["Int", "Int", "Int", "Int"],
        "Int",
        &[],
    ),
    d(
        "__rnx_process_read_stdout",
        "process",
        &["Int", "Int", "Int", "Int"],
        "Int",
        &[],
    ),
    d("__rnx_process_remove_env", "process", &["String"], "Void", &[]),
    d(
        "__rnx_process_run",
        "process",
        &["String", "Array<String>", "String", "Array<String>", "Int", "Int", "Int"],
        "Int",
        &[Sink::SysExecArg(0)],
    ),
    d(
        "__rnx_process_spawn",
        "process",
        &["String", "Array<String>", "String", "Array<String>", "Int", "Int", "Int"],
        "Int",
        &[Sink::SysExecArg(0)],
    ),
    d("__rnx_process_take_stderr", "process", &["Int"], "Int", &[]),
    d("__rnx_process_take_stdout", "process", &["Int"], "Int", &[]),
    d("__rnx_process_try_wait", "process", &["Int"], "Int", &[]),
    d("__rnx_process_wait", "process", &["Int"], "Int", &[]),
    d(
        "__rnx_process_write_stdin",
        "process",
        &["Int", "Int", "Int", "Int"],
        "Int",
        &[],
    ),
    d("__rnx_rwlock_read_lock", "sync", &["Int"], "Void", &[]),
    d("__rnx_rwlock_read_unlock", "sync", &["Int"], "Void", &[]),
    d("__rnx_rwlock_try_read_lock", "sync", &["Int"], "Bool", &[]),
    d("__rnx_rwlock_try_write_lock", "sync", &["Int"], "Bool", &[]),
    d("__rnx_rwlock_write_lock", "sync", &["Int"], "Void", &[]),
    d("__rnx_rwlock_write_unlock", "sync", &["Int"], "Void", &[]),
    d(
        "__rnx_future_start",
        "sync",
        &["Int", "Int", "Int", "Int", "Int"],
        "Int",
        &[],
    ),
    d("__rnx_future_poll", "sync", &["Int"], "Int", &[]),
    d("__rnx_future_cancel", "sync", &["Int"], "Int", &[]),
    d("__rnx_sched_after", "sync", &["Int", "Int", "Any", "Int"], "Int", &[]),
    d("__rnx_sched_cancel", "sync", &["Int"], "Int", &[]),
    d("__rnx_sched_drain", "sync", &["Int"], "Int", &[]),
    d("__rnx_sched_poke", "sync", &[], "Int", &[]),
    d("__rnx_sched_wait_activity", "sync", &["Int"], "Int", &[]),
    d("__rnx_sched_register", "sync", &["Any"], "Int", &[]),
    d("__rnx_sched_register3", "sync", &["Any"], "Int", &[]),
    d("__rnx_sched_signal", "sync", &["Int", "Any", "Int"], "Int", &[]),
    d(
        "__rnx_sched_signal_error",
        "sync",
        &["Int", "Any", "Int", "Int"],
        "Int",
        &[],
    ),
    d("__rnx_error_record_message", "sync", &["Int"], "String", &[]),
    d("__rnx_error_record_location", "sync", &["Int"], "String", &[]),
    d("__rnx_error_record_backtrace", "sync", &["Int"], "String", &[]),
    d("__rnx_error_record_kind", "sync", &["Int"], "Int", &[]),
    d("__rnx_error_record_origin", "sync", &["Int"], "Int", &[]),
    d("__rnx_error_record_frame_count", "sync", &["Int"], "Int", &[]),
    d("__rnx_error_record_release", "sync", &["Int"], "Int", &[]),
    d("__rnx_async_reject", "core", &["String", "Int"], "Int", &[]),
    d("__rnx_error_take_last", "sync", &[], "Int", &[]),
    d("__rnx_string_char_code_at", "core", &["String", "Int"], "Int", &[]),
    d("__rnx_string_concat", "core", &["String", "String"], "String", &[]),
    d("__rnx_string_from_char_code", "core", &["Int"], "String", &[]),
    d("__rnx_string_index_of", "core", &["String", "String"], "Int", &[]),
    d(
        "__rnx_string_index_of_from",
        "core",
        &["String", "String", "Int"],
        "Int",
        &[],
    ),
    d("__rnx_string_len", "core", &["String"], "Int", &[]),
    d("__rnx_string_slice", "core", &["String", "Int", "Int"], "String", &[]),
    d("__rnx_string_split", "core", &["String", "String"], "Array<String>", &[]),
    d("__rnx_string_trim", "core", &["String"], "String", &[]),
    d("__rnx_ptr_atomic_cas_i64", "sync", &["Int", "Int", "Int"], "Bool", &[]),
    d("__rnx_ptr_atomic_cas_i8", "sync", &["Int", "Byte", "Byte"], "Bool", &[]),
    d("__rnx_ptr_atomic_fetch_add_i64", "sync", &["Int", "Int"], "Int", &[]),
    d("__rnx_ptr_atomic_fetch_add_i8", "sync", &["Int", "Byte"], "Byte", &[]),
    d("__rnx_ptr_atomic_load_i64", "sync", &["Int"], "Int", &[]),
    d("__rnx_ptr_atomic_load_i8", "sync", &["Int"], "Byte", &[]),
    d("__rnx_ptr_atomic_store_i64", "sync", &["Int", "Int"], "Void", &[]),
    d("__rnx_ptr_atomic_store_i8", "sync", &["Int", "Byte"], "Void", &[]),
    d("__rnx_array_sync_from_any", "core", &["Int", "Int", "Int", "Int"], "Void", &[]),
    d("__rnx_sync_atomic_cas", "sync", &["Int", "Int", "Int"], "Bool", &[]),
    d("__rnx_sync_atomic_fetch_add", "sync", &["Int", "Int"], "Int", &[]),
    d("__rnx_sync_atomic_get", "sync", &["Int"], "Int", &[]),
    d("__rnx_sync_atomic_set", "sync", &["Int", "Int"], "Void", &[]),
    d("__rnx_sync_channel_drop", "sync", &["Int"], "Void", &[]),
    d("__rnx_sync_channel_len", "sync", &["Int"], "Int", &[]),
    d("__rnx_sync_channel_recv", "sync", &["Int"], "Any", &[]),
    d("__rnx_sync_channel_send", "sync", &["Int", "Any"], "Void", &[]),
    d("__rnx_sync_channel_send_array", "sync", &["Int", "Array"], "Void", &[]),
    d("__rnx_sync_channel_send_obj", "sync", &["Int", "Any"], "Void", &[]),
    d("__rnx_sync_channel_send_str", "sync", &["Int", "String"], "Void", &[]),
    d("__rnx_sync_channel_try_recv", "sync", &["Int"], "Int", &[]),
    d("__rnx_sysreg_read", "core", &["Int"], "Int", &[]),
    d("__rnx_sysreg_write", "core", &["Int", "Int"], "Void", &[]),
    d("__rnx_thread_join_err", "sync", &["Int"], "String", &[]),
    d("__rnx_thread_join_val", "sync", &["Int"], "Any", &[]),
    d("__rnx_thread_pool_parallel_closure", "sync", &["Int", "Int", "Int", "Int", "Int"], "Void", &[]),
    d(
        "__rnx_thread_pool_submit_closure",
        "sync",
        &["Int", "Int", "Int", "Int", "Int"],
        "Int",
        &[],
    ),
    d(
        "__rnx_thread_pool_submit_handle",
        "sync",
        &["Int", "Int", "Int", "Int", "Int"],
        "Int",
        &[],
    ),
    d("__rnx_thread_spawn_closure", "sync", &["Int", "Int"], "Int", &[]),
    d("__rnx_task_await_err", "sync", &["Int"], "String", &[]),
    d("__rnx_task_await_val", "sync", &["Int"], "Any", &[]),
    d("__rnx_tls_close", "net", &["Int"], "Int", &[]),
    d("__rnx_tls_connect_start", "net", &["Int", "String"], "Int", &[]),
    d("__rnx_tls_error_text", "net", &["Int"], "String", &[]),
    d("__rnx_tls_handshake_start", "net", &["Int"], "Int", &[]),
    d("__rnx_tls_handshake_wait", "net", &["Int"], "Int", &[]),
    d("__rnx_tls_recv_get", "net", &["Int", "Int"], "Int", &[]),
    d("__rnx_tls_recv_or_wait", "net", &["Int", "Int"], "Int", &[]),
    d("__rnx_tls_send_or_wait", "net", &["Int", "Int"], "Int", &[]),
    d("__rnx_type_name", "core", &["Int"], "String", &[]),
    d("__rnx_typeof_any", "core", &["Any"], "String", &[]),
    d("__rnx_test_event", "testing", &["String", "String", "String", "Int", "String"], "Void", &[]),
    d("__rnx_clock_wall_ms", "time", &[], "Int", &[Sink::Clock]),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn analyze_caps(src: &str) -> Result<Vec<String>, crate::capabilities::SecurityDiagnostic> {
        let module =
            crate::parser::Parser::parse_module(src).unwrap_or_else(|e| panic!("parse: {e}"));
        let report = crate::capabilities::analyze(&module, src, "pkg.rnx")?;
        let mut out: Vec<String> = report.capabilities.iter().map(|c| c.to_string()).collect();
        out.sort();
        Ok(out)
    }

    fn caps(src: &str) -> Vec<String> {
        analyze_caps(src).unwrap_or_else(|e| panic!("analyze: {e}"))
    }

    #[test]
    fn fs_read_dir_and_glob_runtime_decls_use_dir_sink() {
        for name in [
            "__rnx_fs_read_dir",
            "__rnx_fs_read_dir_err",
            "__rnx_fs_glob",
            "__rnx_fs_glob_err",
        ] {
            let decl = lookup(name).unwrap_or_else(|| panic!("missing {name}"));
            assert_eq!(decl.sinks.len(), 1, "{name}");
            assert_eq!(decl.sinks[0], Sink::FsReadDirArg(0), "{name}");
        }
    }

    #[test]
    fn fs_read_dir_runtime_literal_records_directory_scope() {
        let src = "import { fn __rnx_fs_read_dir_err(path: String): String, fn __rnx_fs_read_dir(path: String): Array<String> } from runtime \"fs\"\nfn Main(): Int {\n    let e = __rnx_fs_read_dir_err(\"/var/data\");\n    if e.len() != 0 { return 1; }\n    __rnx_fs_read_dir(\"/var/data\");\n    return 0;\n}\n";
        assert_eq!(caps(src), vec!["fs:read:/var/data/**".to_string()]);
    }

    #[test]
    fn fs_glob_runtime_literal_records_base_directory_scope() {
        let src = "import { fn __rnx_fs_glob(pattern: String): Array<String> } from runtime \"fs\"\nfn Main(): Int {\n    __rnx_fs_glob(\"/var/data/*.txt\");\n    return 0;\n}\n";
        assert_eq!(caps(src), vec!["fs:read:/var/data/**".to_string()]);
    }

    #[test]
    fn fs_read_dir_runtime_param_records_delegated() {
        let src = "import { fn __rnx_fs_read_dir(path: String): Array<String> } from runtime \"fs\"\nfn Main(p: String): Int {\n    __rnx_fs_read_dir(p);\n    return 0;\n}\n";
        assert_eq!(caps(src), vec!["fs:delegated".to_string()]);
    }

    #[test]
    fn fs_read_dir_runtime_mutated_param_is_s201() {
        let src = "import { fn __rnx_fs_read_dir(path: String): Array<String> } from runtime \"fs\"\nfn Main(p: String): Int {\n    __rnx_fs_read_dir(p + \"/sub\");\n    return 0;\n}\n";
        let err = analyze_caps(src).unwrap_err();
        assert!(err.to_string().contains("S201"), "{err}");
    }

    #[test]
    fn fs_read_dir_runtime_dynamic_records_wildcard() {
        let src = "import { fn __rnx_env_cwd(): String } from runtime \"env\"\nimport { fn __rnx_fs_read_dir(path: String): Array<String> } from runtime \"fs\"\nfn Main(): Int {\n    let p = __rnx_env_cwd();\n    __rnx_fs_read_dir(p);\n    return 0;\n}\n";
        assert_eq!(caps(src), vec!["fs:read:*".to_string()]);
    }

    const CONNECT_SRC: &str = "import { fn __rnx_net_connect_start(host: String, port: Int): Int } from runtime \"net\"\n";

    #[test]
    fn net_clock_random_runtime_rows_carry_sinks() {
        let cases: &[(&str, &[Sink])] = &[
            ("__rnx_net_connect_start", &[Sink::NetConnectArg(0, 1)]),
            ("__rnx_net_listener_bind", &[Sink::NetListenArg(0, 1)]),
            ("__rnx_dns_lookup_start", &[Sink::NetResolveArg(0)]),
            ("__rnx_clock_mono", &[Sink::Clock]),
            ("__rnx_crypto_random_u64", &[Sink::Random]),
            ("__rnx_prng_next", &[]),
            ("__rnx_prng_seed", &[]),
            ("__rnx_tls_connect_start", &[]),
        ];
        for (name, want) in cases {
            let decl = lookup(name).unwrap_or_else(|| panic!("missing {name}"));
            assert_eq!(decl.sinks, *want, "{name}");
        }
    }

    #[test]
    fn net_connect_literal_host_and_port_record_endpoint() {
        let src = format!("{CONNECT_SRC}fn Main(): Int {{\n    __rnx_net_connect_start(\"api.example.com\", 443);\n    return 0;\n}}\n");
        assert_eq!(caps(&src), vec!["net:connect:api.example.com:443".to_string()]);
    }

    #[test]
    fn net_connect_let_bound_port_records_endpoint() {
        let src = format!("{CONNECT_SRC}fn Main(): Int {{\n    let p = 443;\n    __rnx_net_connect_start(\"api.example.com\", p);\n    return 0;\n}}\n");
        assert_eq!(caps(&src), vec!["net:connect:api.example.com:443".to_string()]);
    }

    #[test]
    fn net_connect_concat_host_literal_records_endpoint() {
        let src = format!("{CONNECT_SRC}fn Main(): Int {{\n    __rnx_net_connect_start(\"api.\" + \"example.com\", 443);\n    return 0;\n}}\n");
        assert_eq!(caps(&src), vec!["net:connect:api.example.com:443".to_string()]);
    }

    #[test]
    fn net_connect_dynamic_port_records_host_only() {
        let src = format!("{CONNECT_SRC}fn Main(port: Int): Int {{\n    __rnx_net_connect_start(\"api.example.com\", port);\n    return 0;\n}}\n");
        assert_eq!(caps(&src), vec!["net:connect:api.example.com".to_string()]);
    }

    #[test]
    fn net_connect_zero_and_out_of_range_port_record_host_only() {
        for port in [0, 65536, 99999] {
            let src = format!("{CONNECT_SRC}fn Main(): Int {{\n    __rnx_net_connect_start(\"api.example.com\", {port});\n    return 0;\n}}\n");
            assert_eq!(caps(&src), vec!["net:connect:api.example.com".to_string()], "port {port}");
        }
    }

    #[test]
    fn net_connect_binary_port_records_host_only() {
        let src = format!("{CONNECT_SRC}fn Main(): Int {{\n    __rnx_net_connect_start(\"api.example.com\", 40 + 3);\n    return 0;\n}}\n");
        assert_eq!(caps(&src), vec!["net:connect:api.example.com".to_string()]);
    }

    #[test]
    fn net_connect_param_host_records_delegated() {
        let src = format!("{CONNECT_SRC}fn Main(host: String): Int {{\n    __rnx_net_connect_start(host, 443);\n    return 0;\n}}\n");
        assert_eq!(caps(&src), vec!["net:delegated".to_string()]);
    }

    #[test]
    fn net_connect_mutated_host_is_s201() {
        let src = format!("{CONNECT_SRC}fn Main(host: String): Int {{\n    __rnx_net_connect_start(host + \":443\", 443);\n    return 0;\n}}\n");
        let err = analyze_caps(&src).unwrap_err();
        assert!(err.to_string().contains("S201"), "{err}");
    }

    #[test]
    fn net_connect_dynamic_host_records_wildcard() {
        let src = format!("import {{ fn __rnx_env_cwd(): String }} from runtime \"env\"\n{CONNECT_SRC}fn Main(): Int {{\n    let h = __rnx_env_cwd();\n    __rnx_net_connect_start(h, 443);\n    return 0;\n}}\n");
        assert_eq!(caps(&src), vec!["net:connect:*".to_string()]);
    }

    #[test]
    fn net_connect_unbracketed_ipv6_and_slash_host_fall_back_to_wildcard() {
        for host in ["::1", "a/b", ""] {
            let src = format!("{CONNECT_SRC}fn Main(): Int {{\n    __rnx_net_connect_start(\"{host}\", 443);\n    return 0;\n}}\n");
            assert_eq!(caps(&src), vec!["net:connect:*".to_string()], "host {host}");
        }
    }

    #[test]
    fn net_connect_bracketed_ipv6_records_endpoint() {
        let src = format!("{CONNECT_SRC}fn Main(): Int {{\n    __rnx_net_connect_start(\"[::1]\", 443);\n    return 0;\n}}\n");
        assert_eq!(caps(&src), vec!["net:connect:[::1]:443".to_string()]);
    }

    const LISTEN_SRC: &str = "import { fn __rnx_net_listener_bind(host: String, port: Int): Int } from runtime \"net\"\n";

    #[test]
    fn net_listen_literal_host_and_port_record_endpoint() {
        let src = format!("{LISTEN_SRC}fn Main(): Int {{\n    __rnx_net_listener_bind(\"127.0.0.1\", 8080);\n    return 0;\n}}\n");
        assert_eq!(caps(&src), vec!["net:listen:127.0.0.1:8080".to_string()]);
    }

    #[test]
    fn net_listen_zero_or_out_of_range_port_records_host_wildcard_port() {
        for port in [0, 65536] {
            let src = format!("{LISTEN_SRC}fn Main(): Int {{\n    __rnx_net_listener_bind(\"127.0.0.1\", {port});\n    return 0;\n}}\n");
            assert_eq!(caps(&src), vec!["net:listen:127.0.0.1:*".to_string()], "port {port}");
        }
    }

    #[test]
    fn net_listen_dynamic_port_records_host_wildcard_port() {
        let src = format!("{LISTEN_SRC}fn Main(port: Int): Int {{\n    __rnx_net_listener_bind(\"127.0.0.1\", port);\n    return 0;\n}}\n");
        assert_eq!(caps(&src), vec!["net:listen:127.0.0.1:*".to_string()]);
    }

    #[test]
    fn net_listen_dynamic_host_records_wildcard_host_literal_port() {
        let src = format!("import {{ fn __rnx_env_cwd(): String }} from runtime \"env\"\n{LISTEN_SRC}fn Main(): Int {{\n    let h = __rnx_env_cwd();\n    __rnx_net_listener_bind(h, 8080);\n    return 0;\n}}\n");
        assert_eq!(caps(&src), vec!["net:listen:*:8080".to_string()]);
    }

    #[test]
    fn net_listen_both_dynamic_records_wildcard_endpoint() {
        let src = format!("import {{ fn __rnx_env_cwd(): String }} from runtime \"env\"\n{LISTEN_SRC}fn Main(port: Int): Int {{\n    let h = __rnx_env_cwd();\n    __rnx_net_listener_bind(h, port);\n    return 0;\n}}\n");
        assert_eq!(caps(&src), vec!["net:listen:*:*".to_string()]);
    }

    #[test]
    fn net_listen_invalid_host_falls_back_to_wildcard_endpoint() {
        let src = format!("{LISTEN_SRC}fn Main(): Int {{\n    __rnx_net_listener_bind(\"a/b\", 8080);\n    return 0;\n}}\n");
        assert_eq!(caps(&src), vec!["net:listen:*:*".to_string()]);
    }

    #[test]
    fn net_listen_param_host_records_delegated() {
        let src = format!("{LISTEN_SRC}fn Main(host: String): Int {{\n    __rnx_net_listener_bind(host, 8080);\n    return 0;\n}}\n");
        assert_eq!(caps(&src), vec!["net:delegated".to_string()]);
    }

    #[test]
    fn net_listen_mutated_host_is_s201() {
        let src = format!("{LISTEN_SRC}fn Main(host: String): Int {{\n    __rnx_net_listener_bind(host + \"x\", 8080);\n    return 0;\n}}\n");
        let err = analyze_caps(&src).unwrap_err();
        assert!(err.to_string().contains("S201"), "{err}");
    }

    #[test]
    fn net_resolve_literal_and_param_host_record_resolve() {
        let lit_src = "import { fn __rnx_dns_lookup_start(host: String): Int } from runtime \"net\"\nfn Main(): Int {\n    __rnx_dns_lookup_start(\"example.com\");\n    return 0;\n}\n";
        assert_eq!(caps(lit_src), vec!["net:resolve".to_string()]);
        let param_src = "import { fn __rnx_dns_lookup_start(host: String): Int } from runtime \"net\"\nfn Main(host: String): Int {\n    __rnx_dns_lookup_start(host);\n    return 0;\n}\n";
        assert_eq!(caps(param_src), vec!["net:resolve".to_string()]);
    }

    #[test]
    fn clock_and_crypto_random_record_unconditional_capabilities() {
        let src = "import { fn __rnx_clock_mono(): Int } from runtime \"time\"\nimport { fn __rnx_crypto_random_u64(): Int } from runtime \"random\"\nfn Main(): Int {\n    __rnx_clock_mono();\n    __rnx_crypto_random_u64();\n    return 0;\n}\n";
        assert_eq!(caps(src), vec!["clock".to_string(), "random".to_string()]);
    }

    #[test]
    fn prng_and_tls_runtime_calls_record_nothing() {
        let src = "import { fn __rnx_prng_next(state: Array<Int>): Int, fn __rnx_prng_seed(state: Array<Int>, seed: Int): Void } from runtime \"random\"\nimport { fn __rnx_tls_connect_start(tcp: Int, domain: String): Int } from runtime \"net\"\nfn Main(): Int {\n    __rnx_prng_next([1]);\n    __rnx_prng_seed([1], 3);\n    __rnx_tls_connect_start(1, \"example.com\");\n    return 0;\n}\n";
        assert_eq!(caps(src), Vec::<String>::new());
    }

    #[test]
    fn int_literal_path_arg_records_exact_scope() {
        let src = "import { fn __rnx_fs_read_text(path: String): String } from runtime \"fs\"\nfn Main(): Int {\n    __rnx_fs_read_text(3);\n    return 0;\n}\n";
        assert_eq!(caps(src), vec!["fs:read:3".to_string()]);
    }
}

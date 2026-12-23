pub(super) use diagnostics::{Code, Diagnostic};
pub(super) use inkwell::builder::Builder;
pub(super) use inkwell::context::Context;
pub(super) use inkwell::module::Module as LlModule;
pub(super) use inkwell::targets::TargetMachine;
pub(super) use inkwell::types::{BasicMetadataTypeEnum, BasicTypeEnum};
pub(super) use inkwell::values::{
    BasicMetadataValueEnum, BasicValue, BasicValueEnum, FloatValue, FunctionValue, IntValue,
    PointerValue, ValueKind, VectorValue,
};
pub(super) use inkwell::{FloatPredicate, IntPredicate};
pub(super) use lir::instr::*;
pub(super) use std::collections::{BTreeMap, BTreeSet};
pub(super) use std::sync::Arc;

mod instr;
mod lower_fn;
pub mod stdlib_prebuilt;
mod version;

use self::instr::{FnCx, lower_instr};
use self::lower_fn::{build_module, build_module_subset, check_supported};

pub struct Jit<'ctx> {
    module: LlModule<'ctx>,
    funcs: BTreeMap<Arc<str>, FunctionValue<'ctx>>,
    engine: inkwell::execution_engine::ExecutionEngine<'ctx>,
    vec_rets: BTreeSet<Arc<str>>,
    epoch: u64,
    global_allocator: Option<(Arc<str>, Arc<str>)>,
    global_allocator_done: std::sync::atomic::AtomicBool,
    panic_handler: Option<Arc<str>>,
    panic_handler_done: std::sync::atomic::AtomicBool,
}

pub(super) fn global_allocator_fn_names(lir: &Module) -> Option<(Arc<str>, Arc<str>)> {
    let init = lir.functions.iter().find(|f| &*f.name == "__rnx_global_allocator_init")?;
    let mut names: Vec<Arc<str>> = Vec::new();
    for block in &init.blocks {
        for ins in &block.instrs {
            if let Instr::ClosureNew { func, .. } = ins {
                names.push(lir.functions[*func].name.clone());
            }
        }
    }
    if names.len() != 2 {
        return None;
    }
    Some((names[0].clone(), names[1].clone()))
}

// The module data layout is only set after build_module lowers the
// functions, so the active target is the pointer-size source at lowering
// time (the same source as the Wasm32 Any-dtor arm below).
pub(super) fn closure_table_stride_bytes() -> u64 {
    u64::from(sysroot::target::active_target_ref().pointer_width / 8)
}

pub(super) fn panic_handler_fn_name(lir: &Module) -> Option<Arc<str>> {
    let init = lir.functions.iter().find(|f| &*f.name == "__rnx_panic_handler_init")?;
    let mut names: Vec<Arc<str>> = Vec::new();
    for block in &init.blocks {
        for ins in &block.instrs {
            if let Instr::ClosureNew { func, .. } = ins {
                names.push(lir.functions[*func].name.clone());
            }
        }
    }
    if names.len() != 1 {
        return None;
    }
    Some(names[0].clone())
}

// Dropping the ExecutionEngine releases the memory its code lives in.
// Workers spawned from that code keep running after the entry function
// returns, so retiring the epoch first waits for them to leave.
impl Drop for Jit<'_> {
    fn drop(&mut self) {
        runtime::native::rnx_jit_module_retire(self.epoch);
    }
}

type JitFn0 = unsafe extern "C" fn() -> i64;
type JitFn1 = unsafe extern "C" fn(i64) -> i64;
type JitFn2 = unsafe extern "C" fn(i64, i64) -> i64;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OptLevel {
    Dev,
    Release,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum CpuVersions {
    #[default]
    Fat,
    Baseline,
}

impl CpuVersions {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim() {
            "fat" => Ok(Self::Fat),
            "baseline" => Ok(Self::Baseline),
            other => Err(format!("cpu versions must be `fat` or `baseline`, got `{other}`")),
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fat => "fat",
            Self::Baseline => "baseline",
        }
    }
    pub fn from_env() -> Self {
        match std::env::var_os("RNX_CPU_VERSIONS") {
            Some(v) => v.to_str().and_then(|s| Self::parse(s).ok()).unwrap_or(Self::Fat),
            None => Self::Fat,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct DebugInfo {
    pub file: String,
    pub dir: String,
    pub lines: BTreeMap<Arc<str>, (u32, u32)>,
}

const DW_ATE_SIGNED: u32 = 5;

struct ActiveDebug<'ctx> {
    builder: inkwell::debug_info::DebugInfoBuilder<'ctx>,
    subs: BTreeMap<Arc<str>, inkwell::debug_info::DISubprogram<'ctx>>,
}

fn start_debug<'ctx>(
    context: &'ctx Context,
    module: &LlModule<'ctx>,
    lir: &Module,
    info: &DebugInfo,
    funcs: &BTreeMap<Arc<str>, FunctionValue<'ctx>>,
    define: Option<&BTreeSet<usize>>,
) -> Result<ActiveDebug<'ctx>, Diagnostic> {
    use inkwell::debug_info::{
        AsDIScope, DIFlags, DIFlagsConstants, DWARFEmissionKind, DWARFSourceLanguage,
    };
    module.add_basic_value_flag(
        "Debug Info Version",
        inkwell::module::FlagBehavior::Warning,
        context.i32_type().const_int(3, false),
    );
    let (dibuilder, cu) = module.create_debug_info_builder(
        false,
        DWARFSourceLanguage::C,
        &info.file,
        &info.dir,
        "rnx",
        false,
        "",
        0,
        "",
        DWARFEmissionKind::Full,
        0,
        false,
        false,
        "",
        "",
    );
    let file = cu.get_file();
    let i64di = dibuilder
        .create_basic_type("long", 64, DW_ATE_SIGNED, DIFlags::ZERO)
        .map_err(|e| Diagnostic::new(Code::E108, format!("llvm debug type: {e}")))?;
    let sub_ty = dibuilder.create_subroutine_type(file, Some(i64di.as_type()), &[], DIFlags::ZERO);
    let mut subs = BTreeMap::new();
    for (i, f) in lir.functions.iter().enumerate() {
        if !define.is_none_or(|d| d.contains(&i)) {
            continue;
        }
        let (line, _) = info.lines.get(&*f.name).copied().unwrap_or((1, 1));
        let sp = dibuilder.create_function(
            cu.as_debug_info_scope(),
            &f.name,
            None,
            file,
            line,
            sub_ty,
            true,
            true,
            line,
            DIFlags::ZERO,
            false,
        );
        if let Some(fv) = funcs.get(&*f.name) {
            fv.set_subprogram(sp);
        }
        subs.insert(Arc::clone(&f.name), sp);
    }
    Ok(ActiveDebug {
        builder: dibuilder,
        subs,
    })
}

pub type PerfMap = (i64, Vec<PerfEntry>);

pub type PerfEntry = (Arc<str>, usize, usize);

static LLVM_JIT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn jit_lock() -> std::sync::MutexGuard<'static, ()> {
    LLVM_JIT_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn execute_with_map(lir: &Module, entry: &str) -> Result<PerfMap, Diagnostic> {
    let context = Context::create();
    let jit = Jit::compile(&context, lir, "rnx_test")?;
    let mut addrs: Vec<(Arc<str>, usize)> = {
        let _guard = jit_lock();
        let mut addrs: Vec<(Arc<str>, usize)> = Vec::new();
        for name in jit.funcs.keys() {
            let addr = jit
                .engine
                .get_function_address(name)
                .map_err(|e| Diagnostic::new(Code::E108, format!("addr {name}: {e}")))?;
            addrs.push((name.clone(), addr));
        }
        addrs
    };
    addrs.sort_by_key(|(_, addr)| *addr);
    let mut entries = Vec::with_capacity(addrs.len());
    for (i, (name, addr)) in addrs.iter().enumerate() {
        let size = if i + 1 < addrs.len() {
            addrs[i + 1].1.saturating_sub(*addr)
        } else {
            0
        };
        entries.push((name.clone(), *addr, size));
    }
    let value = jit.call(entry, &[])?;
    Ok((value, entries))
}

impl<'ctx> Jit<'ctx> {
    pub fn compile(
        context: &'ctx Context,
        lir: &Module,
        name: &str,
    ) -> Result<Jit<'ctx>, Diagnostic> {
        let _guard = jit_lock();
        runtime::native::rnx_set_closure_epoch(runtime::native::rnx_claim_closure_epoch());
        for f in &lir.functions {
            check_supported(lir, f)?;
        }
        let used_foreign = lir::instr::used_native_symbols_pairs(lir);
        let (module, mut funcs) =
            build_module(context, lir, name, false, None, None, Some(&used_foreign))?;
        {
            let (triple_ref, machine) = make_machine(None, OptLevel::Release)?;
            module.set_triple(&triple_ref);
            module.set_data_layout(&machine.get_target_data().get_data_layout());
            use inkwell::passes::PassBuilderOptions;
            module
                .run_passes("default<O2>", &machine, PassBuilderOptions::create())
                .map_err(|e| Diagnostic::new(Code::E108, format!("llvm jit O2 passes: {e}")))?;
            // O2 DCE may erase unused runtime declarations, so handles from
            // before the passes may dangle; re-resolve by name.
            let mut rebuilt = std::collections::BTreeMap::new();
            for (name, fv) in &funcs {
                let fv_name = fv.get_name().to_string_lossy().into_owned();
                if let Some(nfv) = module.get_function(&fv_name) {
                    rebuilt.insert(name.clone(), nfv);
                }
            }
            funcs = rebuilt;
        }
        let engine = module
            .create_execution_engine()
            .map_err(|e| Diagnostic::new(Code::E108, format!("llvm jit: {e}")))?;
        for (name, addr) in [
            (
                "rnx_alloc",
                runtime::native::rnx_alloc as *const () as usize,
            ),
            ("rnx_free", runtime::native::rnx_free as *const () as usize),
            (
                "rnx_print_str",
                runtime::native::rnx_print_str as *const () as usize,
            ),
            (
                "rnx_print_i64",
                runtime::native::rnx_print_i64 as *const () as usize,
            ),
            (
                "rnx_panic",
                runtime::native::rnx_panic as *const () as usize,
            ),
            (
                "rnx_retain",
                runtime::native::rnx_retain as *const () as usize,
            ),
            (
                "rnx_string_concat",
                runtime::native::rnx_string_concat as *const () as usize,
            ),
            (
                "rnx_string_split",
                runtime::native::rnx_string_split as *const () as usize,
            ),
            (
                "rnx_string_eq",
                runtime::native::rnx_string_eq as *const () as usize,
            ),
            (
                "rnx_string_cmp",
                runtime::native::rnx_string_cmp as *const () as usize,
            ),
            (
                "rnx_print_val",
                runtime::native::rnx_print_val as *const () as usize,
            ),
            (
                "rnx_print_str",
                runtime::native::rnx_print_str as *const () as usize,
            ),
            (
                "rnx_int_to_str",
                runtime::native::rnx_int_to_str as *const () as usize,
            ),
            (
                "rnx_uint_to_str",
                runtime::native::rnx_uint_to_str as *const () as usize,
            ),
            (
                "rnx_bool_to_str",
                runtime::native::rnx_bool_to_str as *const () as usize,
            ),
            (
                "rnx_any_to_str",
                runtime::native::rnx_any_to_str as *const () as usize,
            ),
            (
                "rnx_eq_any_str",
                runtime::native::rnx_eq_any_str as *const () as usize,
            ),
            (
                "rnx_eq_any",
                runtime::native::rnx_eq_any as *const () as usize,
            ),
            (
                "rnx_float_to_str",
                runtime::native::rnx_float_to_str as *const () as usize,
            ),
            (
                "rnx_float32_to_str",
                runtime::native::rnx_float32_to_str as *const () as usize,
            ),
            (
                "rnx_release_str",
                runtime::native::rnx_release_str as *const () as usize,
            ),
            (
                "rnx_array_new",
                runtime::native::rnx_array_new as *const () as usize,
            ),
            (
                "rnx_array_push",
                runtime::native::rnx_array_push as *const () as usize,
            ),
            (
                "rnx_array_get",
                runtime::native::rnx_array_get as *const () as usize,
            ),
            (
                "rnx_array_set",
                runtime::native::rnx_array_set as *const () as usize,
            ),
            (
                "rnx_array_get_unchecked",
                runtime::native::rnx_array_get_unchecked as *const () as usize,
            ),
            (
                "rnx_array_set_unchecked",
                runtime::native::rnx_array_set_unchecked as *const () as usize,
            ),
            (
                "rnx_array_len",
                runtime::native::rnx_array_len as *const () as usize,
            ),
            (
                "rnx_string_len",
                runtime::native::rnx_string_len as *const () as usize,
            ),
            (
                "rnx_string_slice",
                runtime::native::rnx_string_slice as *const () as usize,
            ),
            (
                "rnx_string_index_of",
                runtime::native::rnx_string_index_of as *const () as usize,
            ),
            (
                "rnx_string_index_of_from",
                runtime::native::rnx_string_index_of_from as *const () as usize,
            ),
            (
                "rnx_string_trim",
                runtime::native::rnx_string_trim as *const () as usize,
            ),
            (
                "rnx_string_char_code_at",
                runtime::native::rnx_string_char_code_at as *const () as usize,
            ),
            (
                "rnx_string_from_char_code",
                runtime::native::rnx_string_from_char_code as *const () as usize,
            ),
            (
                "rnx_array_pop",
                runtime::native::rnx_array_pop as *const () as usize,
            ),
            (
                "rnx_any_box",
                runtime::native::rnx_any_box as *const () as usize,
            ),
            (
                "rnx_any_unbox",
                runtime::native::rnx_any_unbox as *const () as usize,
            ),
            (
                "rnx_any_unbox_heap",
                runtime::native::rnx_any_unbox_heap as *const () as usize,
            ),
            (
                "rnx_any_retain",
                runtime::native::rnx_any_retain as *const () as usize,
            ),
            (
                "rnx_any_release_box",
                runtime::native::rnx_any_release_box as *const () as usize,
            ),
            (
                "rnx_any_release",
                runtime::native::rnx_any_release as *const () as usize,
            ),
            (
                "rnx_heap_track",
                runtime::native::rnx_heap_track as *const () as usize,
            ),
            (
                "rnx_closure_new",
                runtime::native::rnx_closure_new as *const () as usize,
            ),
            (
                "rnx_closure_set",
                runtime::native::rnx_closure_set as *const () as usize,
            ),
            (
                "rnx_closure_release",
                runtime::native::rnx_closure_release as *const () as usize,
            ),
            (
                "rnx_thread_spawn_closure",
                runtime::native::rnx_thread_spawn_closure as *const () as usize,
            ),
            (
                "rnx_thread_join_val",
                runtime::native::rnx_thread_join_val as *const () as usize,
            ),
            (
                "rnx_thread_join_err",
                runtime::native::rnx_thread_join_err as *const () as usize,
            ),
            (
                "rnx_task_await_val",
                runtime::native::rnx_task_await_val as *const () as usize,
            ),
            (
                "rnx_task_await_err",
                runtime::native::rnx_task_await_err as *const () as usize,
            ),
            (
                "rnx_pool_new",
                runtime::native::rnx_pool_new as *const () as usize,
            ),
            (
                "rnx_thread_pool_submit_handle",
                runtime::native::rnx_thread_pool_submit_handle as *const () as usize,
            ),
            (
                "rnx_thread_pool_submit_closure",
                runtime::native::rnx_thread_pool_submit_closure as *const () as usize,
            ),
            (
                "rnx_thread_pool_parallel_closure",
                runtime::native::rnx_thread_pool_parallel_closure as *const () as usize,
            ),
            (
                "rnx_closure_register",
                runtime::native::rnx_closure_register as *const () as usize,
            ),
            (
                "rnx_panic_str",
                runtime::native::rnx_panic_str as *const () as usize,
            ),
            (
                "rnx_fatal_span",
                runtime::native::rnx_fatal_span as *const () as usize,
            ),
            (
                "rnx_release_array",
                runtime::native::rnx_release_array as *const () as usize,
            ),
            (
                "rnx_thread_spawn",
                runtime::native::rnx_thread_spawn as *const () as usize,
            ),
            (
                "rnx_thread_join",
                runtime::native::rnx_thread_join as *const () as usize,
            ),
            (
                "rnx_clock_monotonic_nanos",
                runtime::native::rnx_clock_monotonic_nanos as *const () as usize,
            ),
            (
                "rnx_clock_wall_ms",
                runtime::native::rnx_clock_wall_ms as *const () as usize,
            ),
            (
                "rnx_dev_tick",
                runtime::native::rnx_dev_tick as *const () as usize,
            ),
            (
                "rnx_sleep_nanos",
                runtime::native::rnx_sleep_nanos as *const () as usize,
            ),
            (
                "rnx_crypto_random_u64",
                runtime::native::rnx_crypto_random_u64 as *const () as usize,
            ),
            (
                "rnx_crypto_aes_gcm_encrypt",
                runtime::native::rnx_crypto_aes_gcm_encrypt as *const () as usize,
            ),
            (
                "rnx_crypto_aes_gcm_decrypt",
                runtime::native::rnx_crypto_aes_gcm_decrypt as *const () as usize,
            ),
            (
                "rnx_crypto_ed25519_generate",
                runtime::native::rnx_crypto_ed25519_generate as *const () as usize,
            ),
            (
                "rnx_crypto_ed25519_public",
                runtime::native::rnx_crypto_ed25519_public as *const () as usize,
            ),
            (
                "rnx_crypto_ed25519_sign",
                runtime::native::rnx_crypto_ed25519_sign as *const () as usize,
            ),
            (
                "rnx_crypto_ed25519_verify",
                runtime::native::rnx_crypto_ed25519_verify as *const () as usize,
            ),
            (
                "rnx_prng_seed",
                runtime::native::rnx_prng_seed as *const () as usize,
            ),
            (
                "rnx_prng_next",
                runtime::native::rnx_prng_next as *const () as usize,
            ),
            (
                "rnx_file_open",
                runtime::native::rnx_file_open as *const () as usize,
            ),
            (
                "rnx_file_close",
                runtime::native::rnx_file_close as *const () as usize,
            ),
            (
                "rnx_file_read_text",
                runtime::native::rnx_file_read_text as *const () as usize,
            ),
            (
                "rnx_file_read_text_err",
                runtime::native::rnx_file_read_text_err as *const () as usize,
            ),
            (
                "rnx_file_write_text",
                runtime::native::rnx_file_write_text as *const () as usize,
            ),
            (
                "rnx_file_flush",
                runtime::native::rnx_file_flush as *const () as usize,
            ),
            (
                "rnx_file_seek",
                runtime::native::rnx_file_seek as *const () as usize,
            ),
            (
                "rnx_file_tell",
                runtime::native::rnx_file_tell as *const () as usize,
            ),
            (
                "rnx_file_lock",
                runtime::native::rnx_file_lock as *const () as usize,
            ),
            (
                "rnx_file_unlock",
                runtime::native::rnx_file_unlock as *const () as usize,
            ),
            (
                "rnx_file_lock_err",
                runtime::native::rnx_file_lock_err as *const () as usize,
            ),
            (
                "rnx_file_from_handle",
                runtime::native::rnx_file_from_handle as *const () as usize,
            ),
            (
                "rnx_io_is_tty",
                runtime::native::rnx_io_is_tty as *const () as usize,
            ),
            (
                "rnx_io_winsize",
                runtime::native::rnx_io_winsize as *const () as usize,
            ),
            (
                "rnx_io_read_line",
                runtime::native::rnx_io_read_line as *const () as usize,
            ),
            (
                "rnx_io_set_raw",
                runtime::native::rnx_io_set_raw as *const () as usize,
            ),
            (
                "rnx_io_warn_missing_arg",
                runtime::native::rnx_io_warn_missing_arg as *const () as usize,
            ),
            (
                "rnx_file_read_bytes",
                runtime::native::rnx_file_read_bytes as *const () as usize,
            ),
            (
                "rnx_file_write_bytes",
                runtime::native::rnx_file_write_bytes as *const () as usize,
            ),
            (
                "rnx_regex_compile",
                runtime::native::rnx_regex_compile as *const () as usize,
            ),
            (
                "rnx_regex_error",
                runtime::native::rnx_regex_error as *const () as usize,
            ),
            (
                "rnx_regex_free",
                runtime::native::rnx_regex_free as *const () as usize,
            ),
            (
                "rnx_regex_escape",
                runtime::native::rnx_regex_escape as *const () as usize,
            ),
            (
                "rnx_regex_fail",
                runtime::native::rnx_regex_fail as *const () as usize,
            ),
            (
                "rnx_regex_is_match",
                runtime::native::rnx_regex_is_match as *const () as usize,
            ),
            (
                "rnx_regex_capture_count",
                runtime::native::rnx_regex_capture_count as *const () as usize,
            ),
            (
                "rnx_regex_group_names",
                runtime::native::rnx_regex_group_names as *const () as usize,
            ),
            (
                "rnx_regex_group_index",
                runtime::native::rnx_regex_group_index as *const () as usize,
            ),
            (
                "rnx_regex_captures_spans",
                runtime::native::rnx_regex_captures_spans as *const () as usize,
            ),
            (
                "rnx_regex_capture_texts",
                runtime::native::rnx_regex_capture_texts as *const () as usize,
            ),
            (
                "rnx_regex_replace",
                runtime::native::rnx_regex_replace as *const () as usize,
            ),
            (
                "rnx_regex_split",
                runtime::native::rnx_regex_split as *const () as usize,
            ),
            (
                "rnx_arena_new",
                runtime::native::rnx_arena_new as *const () as usize,
            ),
            (
                "rnx_arena_alloc",
                runtime::native::rnx_arena_alloc as *const () as usize,
            ),
            (
                "rnx_arena_reset",
                runtime::native::rnx_arena_reset as *const () as usize,
            ),
            (
                "rnx_arena_generation",
                runtime::native::rnx_arena_generation as *const () as usize,
            ),
            (
                "rnx_arena_track",
                runtime::native::rnx_arena_track as *const () as usize,
            ),
            (
                "rnx_arena_pop_tracked",
                runtime::native::rnx_arena_pop_tracked as *const () as usize,
            ),
            (
                "rnx_arena_destroy",
                runtime::native::rnx_arena_destroy as *const () as usize,
            ),
            (
                "rnx_arena_global_reset",
                runtime::native::rnx_arena_global_reset as *const () as usize,
            ),
            (
                "rnx_set_allocator",
                runtime::native::rnx_set_allocator as *const () as usize,
            ),
            (
                "rnx_set_panic_handler",
                runtime::native::rnx_set_panic_handler as *const () as usize,
            ),
            (
                "rnx_arena_alloc_fn",
                runtime::native::rnx_arena_alloc_fn as *const () as usize,
            ),
            (
                "rnx_arena_free_fn",
                runtime::native::rnx_arena_free_fn as *const () as usize,
            ),
            (
                "rnx_bytes_alloc",
                runtime::native::rnx_bytes_alloc as *const () as usize,
            ),
            (
                "rnx_bytes_free",
                runtime::native::rnx_bytes_free as *const () as usize,
            ),
            (
                "rnx_bytes_len",
                runtime::native::rnx_bytes_len as *const () as usize,
            ),
            (
                "rnx_bytes_cap",
                runtime::native::rnx_bytes_cap as *const () as usize,
            ),
            (
                "rnx_bytes_data",
                runtime::native::rnx_bytes_data as *const () as usize,
            ),
            (
                "rnx_bytes_copy_within",
                runtime::native::rnx_bytes_copy_within as *const () as usize,
            ),
            (
                "rnx_bytes_read_u8",
                runtime::native::rnx_bytes_read_u8 as *const () as usize,
            ),
            (
                "rnx_bytes_read_i8",
                runtime::native::rnx_bytes_read_i8 as *const () as usize,
            ),
            (
                "rnx_bytes_read_u16le",
                runtime::native::rnx_bytes_read_u16le as *const () as usize,
            ),
            (
                "rnx_bytes_read_u16be",
                runtime::native::rnx_bytes_read_u16be as *const () as usize,
            ),
            (
                "rnx_bytes_read_i16le",
                runtime::native::rnx_bytes_read_i16le as *const () as usize,
            ),
            (
                "rnx_bytes_read_i16be",
                runtime::native::rnx_bytes_read_i16be as *const () as usize,
            ),
            (
                "rnx_bytes_read_u32le",
                runtime::native::rnx_bytes_read_u32le as *const () as usize,
            ),
            (
                "rnx_bytes_read_u32be",
                runtime::native::rnx_bytes_read_u32be as *const () as usize,
            ),
            (
                "rnx_bytes_read_i32le",
                runtime::native::rnx_bytes_read_i32le as *const () as usize,
            ),
            (
                "rnx_bytes_read_i32be",
                runtime::native::rnx_bytes_read_i32be as *const () as usize,
            ),
            (
                "rnx_bytes_read_i64le",
                runtime::native::rnx_bytes_read_i64le as *const () as usize,
            ),
            (
                "rnx_bytes_read_i64be",
                runtime::native::rnx_bytes_read_i64be as *const () as usize,
            ),
            (
                "rnx_bytes_write_u8",
                runtime::native::rnx_bytes_write_u8 as *const () as usize,
            ),
            (
                "rnx_bytes_write_u16le",
                runtime::native::rnx_bytes_write_u16le as *const () as usize,
            ),
            (
                "rnx_bytes_write_u16be",
                runtime::native::rnx_bytes_write_u16be as *const () as usize,
            ),
            (
                "rnx_bytes_write_u32le",
                runtime::native::rnx_bytes_write_u32le as *const () as usize,
            ),
            (
                "rnx_bytes_write_u32be",
                runtime::native::rnx_bytes_write_u32be as *const () as usize,
            ),
            (
                "rnx_bytes_write_u64le",
                runtime::native::rnx_bytes_write_u64le as *const () as usize,
            ),
            (
                "rnx_bytes_write_u64be",
                runtime::native::rnx_bytes_write_u64be as *const () as usize,
            ),
            (
                "rnx_bytes_read_f32le",
                runtime::native::rnx_bytes_read_f32le as *const () as usize,
            ),
            (
                "rnx_bytes_read_f32be",
                runtime::native::rnx_bytes_read_f32be as *const () as usize,
            ),
            (
                "rnx_bytes_read_f64le",
                runtime::native::rnx_bytes_read_f64le as *const () as usize,
            ),
            (
                "rnx_bytes_read_f64be",
                runtime::native::rnx_bytes_read_f64be as *const () as usize,
            ),
            (
                "rnx_bytes_write_f32le",
                runtime::native::rnx_bytes_write_f32le as *const () as usize,
            ),
            (
                "rnx_bytes_write_f32be",
                runtime::native::rnx_bytes_write_f32be as *const () as usize,
            ),
            (
                "rnx_bytes_write_f64le",
                runtime::native::rnx_bytes_write_f64le as *const () as usize,
            ),
            (
                "rnx_bytes_write_f64be",
                runtime::native::rnx_bytes_write_f64be as *const () as usize,
            ),
            (
                "rnx_bytes_read_string",
                runtime::native::rnx_bytes_read_string as *const () as usize,
            ),
            (
                "rnx_bytes_write_string",
                runtime::native::rnx_bytes_write_string as *const () as usize,
            ),
            (
                "rnx_path_exists",
                runtime::native::rnx_path_exists as *const () as usize,
            ),
            (
                "rnx_path_remove",
                runtime::native::rnx_path_remove as *const () as usize,
            ),
            (
                "rnx_fs_exists",
                runtime::native::rnx_fs_exists as *const () as usize,
            ),
            (
                "rnx_fs_is_file",
                runtime::native::rnx_fs_is_file as *const () as usize,
            ),
            (
                "rnx_fs_is_dir",
                runtime::native::rnx_fs_is_dir as *const () as usize,
            ),
            (
                "rnx_fs_stat",
                runtime::native::rnx_fs_stat as *const () as usize,
            ),
            (
                "rnx_fs_stat_err",
                runtime::native::rnx_fs_stat_err as *const () as usize,
            ),
            (
                "rnx_fs_read_dir",
                runtime::native::rnx_fs_read_dir as *const () as usize,
            ),
            (
                "rnx_fs_read_dir_err",
                runtime::native::rnx_fs_read_dir_err as *const () as usize,
            ),
            (
                "rnx_fs_glob",
                runtime::native::rnx_fs_glob as *const () as usize,
            ),
            (
                "rnx_fs_glob_err",
                runtime::native::rnx_fs_glob_err as *const () as usize,
            ),
            (
                "rnx_fs_read_link",
                runtime::native::rnx_fs_read_link as *const () as usize,
            ),
            (
                "rnx_fs_read_link_err",
                runtime::native::rnx_fs_read_link_err as *const () as usize,
            ),
            (
                "rnx_fs_canonicalize",
                runtime::native::rnx_fs_canonicalize as *const () as usize,
            ),
            (
                "rnx_fs_canonicalize_err",
                runtime::native::rnx_fs_canonicalize_err as *const () as usize,
            ),
            (
                "rnx_fs_remove",
                runtime::native::rnx_fs_remove as *const () as usize,
            ),
            (
                "rnx_fs_remove_err",
                runtime::native::rnx_fs_remove_err as *const () as usize,
            ),
            (
                "rnx_fs_remove_all",
                runtime::native::rnx_fs_remove_all as *const () as usize,
            ),
            (
                "rnx_fs_remove_all_err",
                runtime::native::rnx_fs_remove_all_err as *const () as usize,
            ),
            (
                "rnx_fs_mkdir_err",
                runtime::native::rnx_fs_mkdir_err as *const () as usize,
            ),
            (
                "rnx_fs_copy_err",
                runtime::native::rnx_fs_copy_err as *const () as usize,
            ),
            (
                "rnx_fs_move_err",
                runtime::native::rnx_fs_move_err as *const () as usize,
            ),
            (
                "rnx_fs_rename_err",
                runtime::native::rnx_fs_rename_err as *const () as usize,
            ),
            (
                "rnx_fs_truncate_err",
                runtime::native::rnx_fs_truncate_err as *const () as usize,
            ),
            (
                "rnx_fs_chmod_err",
                runtime::native::rnx_fs_chmod_err as *const () as usize,
            ),
            (
                "rnx_fs_symlink_err",
                runtime::native::rnx_fs_symlink_err as *const () as usize,
            ),
            (
                "rnx_fs_fsync_err",
                runtime::native::rnx_fs_fsync_err as *const () as usize,
            ),
            (
                "rnx_fs_read_text",
                runtime::native::rnx_fs_read_text as *const () as usize,
            ),
            (
                "rnx_fs_read_text_err",
                runtime::native::rnx_fs_read_text_err as *const () as usize,
            ),
            (
                "rnx_fs_write_text",
                runtime::native::rnx_fs_write_text as *const () as usize,
            ),
            (
                "rnx_fs_write_text_err",
                runtime::native::rnx_fs_write_text_err as *const () as usize,
            ),
            (
                "rnx_fs_read_bytes",
                runtime::native::rnx_fs_read_bytes as *const () as usize,
            ),
            (
                "rnx_fs_read_bytes_err",
                runtime::native::rnx_fs_read_bytes_err as *const () as usize,
            ),
            (
                "rnx_fs_write_bytes",
                runtime::native::rnx_fs_write_bytes as *const () as usize,
            ),
            (
                "rnx_fs_write_bytes_err",
                runtime::native::rnx_fs_write_bytes_err as *const () as usize,
            ),
            (
                "rnx_fs_mmap",
                runtime::native::rnx_fs_mmap as *const () as usize,
            ),
            (
                "rnx_fs_mmap_err",
                runtime::native::rnx_fs_mmap_err as *const () as usize,
            ),
            (
                "rnx_fs_mmap_anon",
                runtime::native::rnx_fs_mmap_anon as *const () as usize,
            ),
            (
                "rnx_fs_mmap_anon_err",
                runtime::native::rnx_fs_mmap_anon_err as *const () as usize,
            ),
            (
                "rnx_fs_mmap_addr",
                runtime::native::rnx_fs_mmap_addr as *const () as usize,
            ),
            (
                "rnx_fs_mmap_len",
                runtime::native::rnx_fs_mmap_len as *const () as usize,
            ),
            (
                "rnx_fs_mmap_flush",
                runtime::native::rnx_fs_mmap_flush as *const () as usize,
            ),
            (
                "rnx_fs_mmap_close",
                runtime::native::rnx_fs_mmap_close as *const () as usize,
            ),
            (
                "rnx_assert",
                runtime::native::rnx_assert as *const () as usize,
            ),
            (
                "rnx_test_check",
                runtime::native::rnx_test_check as *const () as usize,
            ),
            (
                "rnx_test_event",
                runtime::native::rnx_test_event as *const () as usize,
            ),
            (
                "rnx_env_args_count",
                runtime::native::rnx_env_args_count as *const () as usize,
            ),
            (
                "rnx_env_args_get",
                runtime::native::rnx_env_args_get as *const () as usize,
            ),
            (
                "rnx_env_get",
                runtime::native::rnx_env_get as *const () as usize,
            ),
            (
                "rnx_env_has",
                runtime::native::rnx_env_has as *const () as usize,
            ),
            (
                "rnx_env_set",
                runtime::native::rnx_env_set as *const () as usize,
            ),
            (
                "rnx_env_cwd",
                runtime::native::rnx_env_cwd as *const () as usize,
            ),
            (
                "rnx_host_version",
                runtime::native::rnx_host_version as *const () as usize,
            ),
            (
                "rnx_env_exit",
                runtime::native::rnx_env_exit as *const () as usize,
            ),
            (
                "rnx_net_connect_start",
                runtime::native::rnx_net_connect_start as *const () as usize,
            ),
            (
                "rnx_net_take_error",
                runtime::native::rnx_net_take_error as *const () as usize,
            ),
            (
                "rnx_net_connect_wait",
                runtime::native::rnx_net_connect_wait as *const () as usize,
            ),
            (
                "rnx_net_recv_or_wait",
                runtime::native::rnx_net_recv_or_wait as *const () as usize,
            ),
            (
                "rnx_net_send_or_wait",
                runtime::native::rnx_net_send_or_wait as *const () as usize,
            ),
            (
                "rnx_net_recv_get",
                runtime::native::rnx_net_recv_get as *const () as usize,
            ),
            (
                "rnx_net_send_buf",
                runtime::native::rnx_net_send_buf as *const () as usize,
            ),
            (
                "rnx_net_recv_array",
                runtime::native::rnx_net_recv_array as *const () as usize,
            ),
            (
                "rnx_bytes_to_array",
                runtime::native::rnx_bytes_to_array as *const () as usize,
            ),
            (
                "rnx_bytes_from_array",
                runtime::native::rnx_bytes_from_array as *const () as usize,
            ),
            (
                "rnx_net_error_text",
                runtime::native::rnx_net_error_text as *const () as usize,
            ),
            (
                "rnx_net_close",
                runtime::native::rnx_net_close as *const () as usize,
            ),
            (
                "rnx_net_listener_bind",
                runtime::native::rnx_net_listener_bind as *const () as usize,
            ),
            (
                "rnx_net_listener_bind_reuseport",
                runtime::native::rnx_net_listener_bind_reuseport as *const () as usize,
            ),
            (
                "rnx_net_listener_port",
                runtime::native::rnx_net_listener_port as *const () as usize,
            ),
            (
                "rnx_net_listener_accept_start",
                runtime::native::rnx_net_listener_accept_start as *const () as usize,
            ),
            (
                "rnx_net_listener_accept_wait",
                runtime::native::rnx_net_listener_accept_wait as *const () as usize,
            ),
            (
                "rnx_net_listener_close",
                runtime::native::rnx_net_listener_close as *const () as usize,
            ),
            (
                "rnx_tls_connect_start",
                runtime::native::rnx_tls_connect_start as *const () as usize,
            ),
            (
                "rnx_tls_handshake_start",
                runtime::native::rnx_tls_handshake_start as *const () as usize,
            ),
            (
                "rnx_tls_handshake_wait",
                runtime::native::rnx_tls_handshake_wait as *const () as usize,
            ),
            (
                "rnx_tls_recv_or_wait",
                runtime::native::rnx_tls_recv_or_wait as *const () as usize,
            ),
            (
                "rnx_tls_send_or_wait",
                runtime::native::rnx_tls_send_or_wait as *const () as usize,
            ),
            (
                "rnx_tls_recv_get",
                runtime::native::rnx_tls_recv_get as *const () as usize,
            ),
            (
                "rnx_tls_error_text",
                runtime::native::rnx_tls_error_text as *const () as usize,
            ),
            (
                "rnx_tls_close",
                runtime::native::rnx_tls_close as *const () as usize,
            ),
            (
                "rnx_process_pid",
                runtime::native::rnx_process_pid as *const () as usize,
            ),
            (
                "rnx_process_remove_env",
                runtime::native::rnx_process_remove_env as *const () as usize,
            ),
            (
                "rnx_process_all_env_count",
                runtime::native::rnx_process_all_env_count as *const () as usize,
            ),
            (
                "rnx_process_all_env_get",
                runtime::native::rnx_process_all_env_get as *const () as usize,
            ),
            (
                "rnx_process_chdir",
                runtime::native::rnx_process_chdir as *const () as usize,
            ),
            (
                "rnx_process_spawn",
                runtime::native::rnx_process_spawn as *const () as usize,
            ),
            (
                "rnx_process_run",
                runtime::native::rnx_process_run as *const () as usize,
            ),
            (
                "rnx_process_pid_of",
                runtime::native::rnx_process_pid_of as *const () as usize,
            ),
            (
                "rnx_process_write_stdin",
                runtime::native::rnx_process_write_stdin as *const () as usize,
            ),
            (
                "rnx_process_read_stdout",
                runtime::native::rnx_process_read_stdout as *const () as usize,
            ),
            (
                "rnx_process_read_stderr",
                runtime::native::rnx_process_read_stderr as *const () as usize,
            ),
            (
                "rnx_process_close_stdin",
                runtime::native::rnx_process_close_stdin as *const () as usize,
            ),
            (
                "rnx_process_wait",
                runtime::native::rnx_process_wait as *const () as usize,
            ),
            (
                "rnx_process_try_wait",
                runtime::native::rnx_process_try_wait as *const () as usize,
            ),
            (
                "rnx_process_kill",
                runtime::native::rnx_process_kill as *const () as usize,
            ),
            (
                "rnx_process_take_stdout",
                runtime::native::rnx_process_take_stdout as *const () as usize,
            ),
            (
                "rnx_process_take_stderr",
                runtime::native::rnx_process_take_stderr as *const () as usize,
            ),
            (
                "rnx_process_exit_code",
                runtime::native::rnx_process_exit_code as *const () as usize,
            ),
            (
                "rnx_process_forget",
                runtime::native::rnx_process_forget as *const () as usize,
            ),
            (
                "rnx_os_platform",
                runtime::native::rnx_os_platform as *const () as usize,
            ),
            (
                "rnx_os_arch",
                runtime::native::rnx_os_arch as *const () as usize,
            ),
            (
                "rnx_os_hostname",
                runtime::native::rnx_os_hostname as *const () as usize,
            ),
            (
                "rnx_os_tmpdir",
                runtime::native::rnx_os_tmpdir as *const () as usize,
            ),
            (
                "rnx_os_homedir",
                runtime::native::rnx_os_homedir as *const () as usize,
            ),
            (
                "rnx_os_cpu_count",
                runtime::native::rnx_os_cpu_count as *const () as usize,
            ),
            (
                "rnx_os_uptime",
                runtime::native::rnx_os_uptime as *const () as usize,
            ),
            (
                "rnx_cpu_features",
                runtime::native::rnx_cpu_features as *const () as usize,
            ),
            (
                "rnx_cpu_has",
                runtime::native::rnx_cpu_has as *const () as usize,
            ),
            (
                "__rnx_hw_register",
                runtime::native::__rnx_hw_register as *const () as usize,
            ),
            (
                "__rnx_hw_register_code",
                runtime::native::__rnx_hw_register_code as *const () as usize,
            ),
            (
                "__rnx_hw_enable",
                runtime::native::__rnx_hw_enable as *const () as usize,
            ),
            (
                "__rnx_hw_disable",
                runtime::native::__rnx_hw_disable as *const () as usize,
            ),
            (
                "__rnx_hw_enabled",
                runtime::native::__rnx_hw_enabled as *const () as usize,
            ),
            (
                "__rnx_hw_end",
                runtime::native::__rnx_hw_end as *const () as usize,
            ),
            (
                "__rnx_port_in",
                runtime::native::__rnx_port_in as *const () as usize,
            ),
            (
                "__rnx_port_out",
                runtime::native::__rnx_port_out as *const () as usize,
            ),
            (
                "__rnx_asm_wait",
                runtime::native::__rnx_asm_wait as *const () as usize,
            ),
            (
                "__rnx_asm_pause",
                runtime::native::__rnx_asm_pause as *const () as usize,
            ),
            (
                "__rnx_asm_barrier",
                runtime::native::__rnx_asm_barrier as *const () as usize,
            ),
            (
                "__rnx_sysreg_read",
                runtime::native::__rnx_sysreg_read as *const () as usize,
            ),
            (
                "__rnx_sysreg_write",
                runtime::native::__rnx_sysreg_write as *const () as usize,
            ),
            (
                "__rnx_msr_read",
                runtime::native::__rnx_msr_read as *const () as usize,
            ),
            (
                "__rnx_msr_write",
                runtime::native::__rnx_msr_write as *const () as usize,
            ),
            (
                "__rnx_cpuid",
                runtime::native::__rnx_cpuid as *const () as usize,
            ),
            (
                "__rnx_rdtsc",
                runtime::native::__rnx_rdtsc as *const () as usize,
            ),
            (
                "__rnx_cr3_read",
                runtime::native::__rnx_cr3_read as *const () as usize,
            ),
            (
                "__rnx_cr3_write",
                runtime::native::__rnx_cr3_write as *const () as usize,
            ),
            (
                "__rnx_invlpg",
                runtime::native::__rnx_invlpg as *const () as usize,
            ),
            (
                "__rnx_dc_cvac",
                runtime::native::__rnx_dc_cvac as *const () as usize,
            ),
            (
                "__rnx_ic_ivau",
                runtime::native::__rnx_ic_ivau as *const () as usize,
            ),
            (
                "__rnx_asm_dsb",
                runtime::native::__rnx_asm_dsb as *const () as usize,
            ),
            (
                "__rnx_asm_dmb",
                runtime::native::__rnx_asm_dmb as *const () as usize,
            ),
            (
                "__rnx_asm_isb",
                runtime::native::__rnx_asm_isb as *const () as usize,
            ),
            (
                "rnx_map_new",
                runtime::native::rnx_map_new as *const () as usize,
            ),
            (
                "rnx_map_set",
                runtime::native::rnx_map_set as *const () as usize,
            ),
            (
                "rnx_map_get",
                runtime::native::rnx_map_get as *const () as usize,
            ),
            (
                "rnx_map_has",
                runtime::native::rnx_map_has as *const () as usize,
            ),
            (
                "rnx_map_delete",
                runtime::native::rnx_map_delete as *const () as usize,
            ),
            (
                "rnx_map_len",
                runtime::native::rnx_map_len as *const () as usize,
            ),
            (
                "rnx_map_clear",
                runtime::native::rnx_map_clear as *const () as usize,
            ),
            (
                "rnx_map_keys",
                runtime::native::rnx_map_keys as *const () as usize,
            ),
            (
                "rnx_map_values",
                runtime::native::rnx_map_values as *const () as usize,
            ),
            (
                "rnx_gmap_new",
                runtime::native::rnx_gmap_new as *const () as usize,
            ),
            (
                "rnx_gmap_free",
                runtime::native::rnx_gmap_free as *const () as usize,
            ),
            (
                "rnx_gmap_set",
                runtime::native::rnx_gmap_set as *const () as usize,
            ),
            (
                "rnx_gmap_get",
                runtime::native::rnx_gmap_get as *const () as usize,
            ),
            (
                "rnx_gmap_has",
                runtime::native::rnx_gmap_has as *const () as usize,
            ),
            (
                "rnx_gmap_delete",
                runtime::native::rnx_gmap_delete as *const () as usize,
            ),
            (
                "rnx_gmap_len",
                runtime::native::rnx_gmap_len as *const () as usize,
            ),
            (
                "rnx_gmap_clear",
                runtime::native::rnx_gmap_clear as *const () as usize,
            ),
            (
                "rnx_gmap_keys",
                runtime::native::rnx_gmap_keys as *const () as usize,
            ),
            (
                "rnx_gmap_values",
                runtime::native::rnx_gmap_values as *const () as usize,
            ),
            (
                "rnx_gmap_next_key",
                runtime::native::rnx_gmap_next_key as *const () as usize,
            ),
            (
                "rnx_gmap_key_at",
                runtime::native::rnx_gmap_key_at as *const () as usize,
            ),
            (
                "rnx_json_parse",
                runtime::native::rnx_json_parse as *const () as usize,
            ),
            (
                "rnx_json_parse_typed",
                runtime::native::rnx_json_parse_typed as *const () as usize,
            ),
            (
                "rnx_json_stringify_into",
                runtime::native::rnx_json_stringify_into as *const () as usize,
            ),
            (
                "rnx_json_stringify",
                runtime::native::rnx_json_stringify as *const () as usize,
            ),
            (
                "rnx_json_parse_err",
                runtime::native::rnx_json_parse_err as *const () as usize,
            ),
            (
                "rnx_json_unwrap",
                runtime::native::rnx_json_unwrap as *const () as usize,
            ),
            (
                "rnx_dns_lookup_start",
                runtime::native::rnx_dns_lookup_start as *const () as usize,
            ),
            (
                "rnx_dns_lookup_wait",
                runtime::native::rnx_dns_lookup_wait as *const () as usize,
            ),
            (
                "rnx_dns_lookup_get",
                runtime::native::rnx_dns_lookup_get as *const () as usize,
            ),
            (
                "rnx_dns_lookup_error",
                runtime::native::rnx_dns_lookup_error as *const () as usize,
            ),
            (
                "rnx_release_map",
                runtime::native::rnx_release_map as *const () as usize,
            ),
            (
                "rnx_sync_atomic_get",
                runtime::native::rnx_sync_atomic_get as *const () as usize,
            ),
            (
                "rnx_black_box_i64",
                runtime::native::rnx_black_box_i64 as *const () as usize,
            ),
            (
                "rnx_sync_atomic_set",
                runtime::native::rnx_sync_atomic_set as *const () as usize,
            ),
            (
                "rnx_sync_atomic_fetch_add",
                runtime::native::rnx_sync_atomic_fetch_add as *const () as usize,
            ),
            (
                "rnx_sync_atomic_cas",
                runtime::native::rnx_sync_atomic_cas as *const () as usize,
            ),
            (
                "rnx_ptr_atomic_load_i64",
                runtime::native::rnx_ptr_atomic_load_i64 as *const () as usize,
            ),
            (
                "rnx_ptr_atomic_store_i64",
                runtime::native::rnx_ptr_atomic_store_i64 as *const () as usize,
            ),
            (
                "rnx_ptr_atomic_fetch_add_i64",
                runtime::native::rnx_ptr_atomic_fetch_add_i64 as *const () as usize,
            ),
            (
                "rnx_ptr_atomic_cas_i64",
                runtime::native::rnx_ptr_atomic_cas_i64 as *const () as usize,
            ),
            (
                "rnx_ptr_atomic_load_i8",
                runtime::native::rnx_ptr_atomic_load_i8 as *const () as usize,
            ),
            (
                "rnx_ptr_atomic_store_i8",
                runtime::native::rnx_ptr_atomic_store_i8 as *const () as usize,
            ),
            (
                "rnx_ptr_atomic_fetch_add_i8",
                runtime::native::rnx_ptr_atomic_fetch_add_i8 as *const () as usize,
            ),
            (
                "rnx_ptr_atomic_cas_i8",
                runtime::native::rnx_ptr_atomic_cas_i8 as *const () as usize,
            ),
            (
                "rnx_array_sync_from_any",
                runtime::native::rnx_array_sync_from_any as *const () as usize,
            ),
            (
                "rnx_sync_channel_send",
                runtime::native::rnx_sync_channel_send as *const () as usize,
            ),
            (
                "rnx_sync_channel_send_str",
                runtime::native::rnx_sync_channel_send_str as *const () as usize,
            ),
            (
                "rnx_sync_channel_send_obj",
                runtime::native::rnx_sync_channel_send_obj as *const () as usize,
            ),
            (
                "rnx_sync_channel_send_array",
                runtime::native::rnx_sync_channel_send_array as *const () as usize,
            ),
            (
                "rnx_sync_channel_recv",
                runtime::native::rnx_sync_channel_recv as *const () as usize,
            ),
            (
                "rnx_sync_channel_try_recv",
                runtime::native::rnx_sync_channel_try_recv as *const () as usize,
            ),
            (
                "rnx_sync_channel_len",
                runtime::native::rnx_sync_channel_len as *const () as usize,
            ),
            (
                "rnx_fs_pool_depth",
                runtime::native::rnx_fs_pool_depth as *const () as usize,
            ),
            (
                "rnx_sync_channel_drop",
                runtime::native::rnx_sync_channel_drop as *const () as usize,
            ),
            (
                "rnx_debug_live_count",
                runtime::native::rnx_debug_live_count as *const () as usize,
            ),
            (
                "rnx_any_tag",
                runtime::native::rnx_any_tag as *const () as usize,
            ),
            (
                "rnx_obj_class",
                runtime::native::rnx_obj_class as *const () as usize,
            ),
            (
                "rnx_error_set",
                runtime::native::rnx_error_set as *const () as usize,
            ),
            (
                "rnx_async_reject",
                runtime::native::rnx_async_reject as *const () as usize,
            ),
            (
                "rnx_error_take",
                runtime::native::rnx_error_take as *const () as usize,
            ),
            (
                "rnx_error_take_last",
                runtime::native::rnx_error_take_last as *const () as usize,
            ),
            (
                "rnx_error_class",
                runtime::native::rnx_error_class as *const () as usize,
            ),
            (
                "rnx_error_unbox",
                runtime::native::rnx_error_unbox as *const () as usize,
            ),
            (
                "rnx_error_str",
                runtime::native::rnx_error_str as *const () as usize,
            ),
            (
                "rnx_error_release",
                runtime::native::rnx_error_release as *const () as usize,
            ),
            (
                "rnx_error_set",
                runtime::native::rnx_error_set as *const () as usize,
            ),
            (
                "rnx_async_reject",
                runtime::native::rnx_async_reject as *const () as usize,
            ),
            (
                "rnx_error_take",
                runtime::native::rnx_error_take as *const () as usize,
            ),
            (
                "rnx_error_take_last",
                runtime::native::rnx_error_take_last as *const () as usize,
            ),
            (
                "rnx_error_class",
                runtime::native::rnx_error_class as *const () as usize,
            ),
            (
                "rnx_error_unbox",
                runtime::native::rnx_error_unbox as *const () as usize,
            ),
            (
                "rnx_error_str",
                runtime::native::rnx_error_str as *const () as usize,
            ),
            (
                "rnx_error_release",
                runtime::native::rnx_error_release as *const () as usize,
            ),
            (
                "rnx_note_type",
                runtime::native::rnx_note_type as *const () as usize,
            ),
            (
                "rnx_note_fields",
                runtime::native::rnx_note_fields as *const () as usize,
            ),
            (
                "rnx_note_namespace",
                runtime::native::rnx_note_namespace as *const () as usize,
            ),
            (
                "rnx_note_array_kind",
                runtime::native::rnx_note_array_kind as *const () as usize,
            ),
            (
                "rnx_note_enum",
                runtime::native::rnx_note_enum as *const () as usize,
            ),
            (
                "rnx_io_pretty",
                runtime::native::rnx_io_pretty as *const () as usize,
            ),
            (
                "rnx_type_name",
                runtime::native::rnx_type_name as *const () as usize,
            ),
            (
                "rnx_typeof_any",
                runtime::native::rnx_typeof_any as *const () as usize,
            ),
            (
                "rnx_array_slice",
                runtime::native::rnx_array_slice as *const () as usize,
            ),
            (
                "rnx_defer_push",
                runtime::native::rnx_defer_push as *const () as usize,
            ),
            (
                "rnx_defer_pop",
                runtime::native::rnx_defer_pop as *const () as usize,
            ),
            (
                "rnx_defer_len",
                runtime::native::rnx_defer_len as *const () as usize,
            ),
            (
                "rnx_mutex_lock",
                runtime::native::rnx_mutex_lock as *const () as usize,
            ),
            (
                "rnx_mutex_unlock",
                runtime::native::rnx_mutex_unlock as *const () as usize,
            ),
            (
                "rnx_mutex_try_lock",
                runtime::native::rnx_mutex_try_lock as *const () as usize,
            ),
            (
                "rnx_rwlock_read_lock",
                runtime::native::rnx_rwlock_read_lock as *const () as usize,
            ),
            (
                "rnx_rwlock_read_unlock",
                runtime::native::rnx_rwlock_read_unlock as *const () as usize,
            ),
            (
                "rnx_rwlock_write_lock",
                runtime::native::rnx_rwlock_write_lock as *const () as usize,
            ),
            (
                "rnx_rwlock_write_unlock",
                runtime::native::rnx_rwlock_write_unlock as *const () as usize,
            ),
            (
                "rnx_rwlock_try_read_lock",
                runtime::native::rnx_rwlock_try_read_lock as *const () as usize,
            ),
            (
                "rnx_rwlock_try_write_lock",
                runtime::native::rnx_rwlock_try_write_lock as *const () as usize,
            ),
            (
                "rnx_condvar_wait",
                runtime::native::rnx_condvar_wait as *const () as usize,
            ),
            (
                "rnx_condvar_wait_timeout",
                runtime::native::rnx_condvar_wait_timeout as *const () as usize,
            ),
            (
                "rnx_condvar_notify_one",
                runtime::native::rnx_condvar_notify_one as *const () as usize,
            ),
            (
                "rnx_condvar_notify_all",
                runtime::native::rnx_condvar_notify_all as *const () as usize,
            ),
            (
                "__rnx_sched_register",
                runtime::native::__rnx_sched_register as *const () as usize,
            ),
            (
                "__rnx_sched_register3",
                runtime::native::__rnx_sched_register3 as *const () as usize,
            ),
            (
                "__rnx_sched_signal",
                runtime::native::__rnx_sched_signal as *const () as usize,
            ),
            (
                "__rnx_sched_signal_error",
                runtime::native::__rnx_sched_signal_error as *const () as usize,
            ),
            (
                "rnx_error_message",
                runtime::native::rnx_error_message as *const () as usize,
            ),
            (
                "rnx_error_location",
                runtime::native::rnx_error_location as *const () as usize,
            ),
            (
                "rnx_error_backtrace",
                runtime::native::rnx_error_backtrace as *const () as usize,
            ),
            (
                "rnx_error_kind",
                runtime::native::rnx_error_kind as *const () as usize,
            ),
            (
                "rnx_error_origin",
                runtime::native::rnx_error_origin as *const () as usize,
            ),
            (
                "rnx_error_frame_count",
                runtime::native::rnx_error_frame_count as *const () as usize,
            ),
            (
                "rnx_error_record_release",
                runtime::native::rnx_error_record_release as *const () as usize,
            ),
            (
                "__rnx_sched_after",
                runtime::native::__rnx_sched_after as *const () as usize,
            ),
            (
                "__rnx_sched_drain",
                runtime::native::__rnx_sched_drain as *const () as usize,
            ),
            (
                "__rnx_sched_poke",
                runtime::native::__rnx_sched_poke as *const () as usize,
            ),
            (
                "__rnx_sched_wait_activity",
                runtime::native::__rnx_sched_wait_activity as *const () as usize,
            ),
            (
                "__rnx_sync_evict",
                runtime::native::__rnx_sync_evict as *const () as usize,
            ),
            (
                "__rnx_sched_cancel",
                runtime::native::__rnx_sched_cancel as *const () as usize,
            ),
            (
                "__rnx_future_start",
                runtime::native::__rnx_future_start as *const () as usize,
            ),
            (
                "__rnx_future_poll",
                runtime::native::__rnx_future_poll as *const () as usize,
            ),
            (
                "__rnx_future_cancel",
                runtime::native::__rnx_future_cancel as *const () as usize,
            ),
            (
                "__rnx_reactor_bind_connect",
                runtime::native::reactor::__rnx_reactor_bind_connect as *const () as usize,
            ),
            (
                "__rnx_reactor_bind_recv",
                runtime::native::reactor::__rnx_reactor_bind_recv as *const () as usize,
            ),
            (
                "__rnx_reactor_bind_send",
                runtime::native::reactor::__rnx_reactor_bind_send as *const () as usize,
            ),
            (
                "__rnx_reactor_bind_recv_buf",
                runtime::native::reactor::__rnx_reactor_bind_recv_buf as *const () as usize,
            ),
            (
                "__rnx_reactor_bind_send_buf",
                runtime::native::reactor::__rnx_reactor_bind_send_buf as *const () as usize,
            ),
            (
                "__rnx_reactor_cancel_task",
                runtime::native::reactor::__rnx_reactor_cancel_task as *const () as usize,
            ),
            (
                "__rnx_reactor_bind_accept",
                runtime::native::reactor::__rnx_reactor_bind_accept as *const () as usize,
            ),
            (
                "__rnx_reactor_bind_dns",
                runtime::native::reactor::__rnx_reactor_bind_dns as *const () as usize,
            ),
            (
                "__rnx_reactor_bind_handshake",
                runtime::native::reactor::tls::__rnx_reactor_bind_handshake as *const () as usize,
            ),
            (
                "__rnx_reactor_bind_tls_recv",
                runtime::native::reactor::tls::__rnx_reactor_bind_tls_recv as *const () as usize,
            ),
            (
                "__rnx_reactor_bind_tls_send",
                runtime::native::reactor::tls::__rnx_reactor_bind_tls_send as *const () as usize,
            ),
            (
                "rnx_barrier_wait",
                runtime::native::rnx_barrier_wait as *const () as usize,
            ),
            (
                "rnx_thread_pool_init",
                runtime::native::rnx_thread_pool_init as *const () as usize,
            ),
            (
                "rnx_thread_pool_submit",
                runtime::native::rnx_thread_pool_submit as *const () as usize,
            ),
            (
                "rnx_thread_pool_parallel_for",
                runtime::native::rnx_thread_pool_parallel_for as *const () as usize,
            ),
            (
                "rnx_thread_pool_join",
                runtime::native::rnx_thread_pool_join as *const () as usize,
            ),
            (
                "rnx_thread_pool_shutdown",
                runtime::native::rnx_thread_pool_shutdown as *const () as usize,
            ),
            (
                "rnx_math_sqrt",
                runtime::native::rnx_math_sqrt as *const () as usize,
            ),
            (
                "rnx_math_sin",
                runtime::native::rnx_math_sin as *const () as usize,
            ),
            (
                "rnx_math_cos",
                runtime::native::rnx_math_cos as *const () as usize,
            ),
            (
                "rnx_math_tan",
                runtime::native::rnx_math_tan as *const () as usize,
            ),
            (
                "rnx_math_atan2",
                runtime::native::rnx_math_atan2 as *const () as usize,
            ),
            (
                "rnx_math_pow",
                runtime::native::rnx_math_pow as *const () as usize,
            ),
            (
                "rnx_math_floor",
                runtime::native::rnx_math_floor as *const () as usize,
            ),
            (
                "rnx_math_ceil",
                runtime::native::rnx_math_ceil as *const () as usize,
            ),
            (
                "rnx_math_round",
                runtime::native::rnx_math_round as *const () as usize,
            ),
            (
                "rnx_math_log",
                runtime::native::rnx_math_log as *const () as usize,
            ),
            (
                "rnx_float_nan",
                runtime::native::rnx_float_nan as *const () as usize,
            ),
            (
                "rnx_float_to_bits",
                runtime::native::rnx_float_to_bits as *const () as usize,
            ),
            (
                "rnx_float_from_bits",
                runtime::native::rnx_float_from_bits as *const () as usize,
            ),
            (
                "rnx_float_fma",
                runtime::native::rnx_float_fma as *const () as usize,
            ),
            (
                "rnx_float32_to_bits",
                runtime::native::rnx_float32_to_bits as *const () as usize,
            ),
            (
                "rnx_float32_from_bits",
                runtime::native::rnx_float32_from_bits as *const () as usize,
            ),
            (
                "rnx_genref_create",
                runtime::native::rnx_genref_create as *const () as usize,
            ),
            (
                "rnx_genref_get",
                runtime::native::rnx_genref_get as *const () as usize,
            ),
            (
                "rnx_genref_get_borrowed",
                runtime::native::rnx_genref_get_borrowed as *const () as usize,
            ),
            (
                "rnx_genref_invalidate",
                runtime::native::rnx_genref_invalidate as *const () as usize,
            ),
            (
                "__rnx_tls_load",
                runtime::native::__rnx_tls_load as *const () as usize,
            ),
            (
                "__rnx_tls_store",
                runtime::native::__rnx_tls_store as *const () as usize,
            ),
            (
                "rnx_release",
                runtime::native::rnx_release as *const () as usize,
            ),
        ] {
            if let Some(fv) = module.get_function(name) {
                engine.add_global_mapping(&fv, addr);
            }
        }
        for f in &lir.foreign {
            if !used_foreign.contains(&(f.lib.clone(), f.symbol.clone())) {
                continue;
            }
            let Some(fv) = module.get_function(&f.symbol) else {
                continue;
            };
            let addr = runtime::native::resolve_foreign(&f.lib, &f.symbol).ok_or_else(|| {
                Diagnostic::new(
                    Code::E108,
                    format!(
                        "unknown foreign symbol `{}` in native lib `{}`",
                        f.symbol, f.lib
                    ),
                )
            })? as usize;
            engine.add_global_mapping(&fv, addr);
        }
        let mut lo = usize::MAX;
        let mut hi = 0usize;
        for (i, f) in lir.functions.iter().enumerate() {
            if !f.is_closure {
                continue;
            }
            let fv: FunctionValue<'ctx> = funcs.get(&*f.name).copied().ok_or_else(|| {
                Diagnostic::new(
                    Code::E108,
                    format!("llvm jit: missing closure `{}`", f.name),
                )
            })?;
            let addr = engine
                .get_function_address(&fv.get_name().to_string_lossy())
                .map_err(|e| Diagnostic::new(Code::E108, format!("llvm jit closure addr: {e}")))?;
            lo = lo.min(addr);
            hi = hi.max(addr);
            runtime::native::rnx_closure_register(runtime::native::rnx_closure_tag(i as u64), addr);
        }
        // Non-closure entries reach the spawn paths as bare function
        // pointers, so the whole code span has to resolve to this epoch.
        for f in lir.functions.iter().filter(|f| !f.is_closure) {
            if let Some(fv) = funcs.get(&*f.name) {
                if let Ok(addr) = engine.get_function_address(&fv.get_name().to_string_lossy()) {
                    lo = lo.min(addr);
                    hi = hi.max(addr);
                }
            }
        }
        let epoch = runtime::native::current_closure_epoch();
        if hi >= lo {
            runtime::native::rnx_jit_module_register(epoch, lo, hi);
        }
        Ok(Jit {
            module,
            funcs,
            engine,
            epoch,
            global_allocator: global_allocator_fn_names(lir),
            global_allocator_done: std::sync::atomic::AtomicBool::new(false),
            panic_handler: panic_handler_fn_name(lir),
            panic_handler_done: std::sync::atomic::AtomicBool::new(false),
            vec_rets: lir
                .functions
                .iter()
                .filter(|f| matches!(f.ret, LirType::Vec4f | LirType::Vec4i))
                .map(|f| Arc::clone(&f.name))
                .collect(),
        })
    }

    pub fn call(&self, name: &str, args: &[i64]) -> Result<i64, Diagnostic> {
        runtime::guard::guard_install();
        if !self.panic_handler_done.swap(true, std::sync::atomic::Ordering::SeqCst) {
            if let Some(handler_name) = &self.panic_handler {
                let handler_addr = {
                    let _guard = jit_lock();
                    self.engine.get_function_address(handler_name).map_err(|e| Diagnostic::new(Code::E108, format!("addr: {e}")))?
                };
                let handler_fn: runtime::native::RnxPanicHandlerFn = unsafe { std::mem::transmute(handler_addr) };
                unsafe { runtime::native::rnx_set_panic_handler(Some(handler_fn)) };
            }
        }
        if !self.global_allocator_done.swap(true, std::sync::atomic::Ordering::SeqCst) {
            if let Some((alloc_name, free_name)) = &self.global_allocator {
                let (alloc_addr, free_addr) = {
                    let _guard = jit_lock();
                    let a = self.engine.get_function_address(alloc_name).map_err(|e| Diagnostic::new(Code::E108, format!("addr: {e}")))?;
                    let b = self.engine.get_function_address(free_name).map_err(|e| Diagnostic::new(Code::E108, format!("addr: {e}")))?;
                    (a, b)
                };
                let alloc_fn: runtime::native::RnxAllocFn = unsafe { std::mem::transmute(alloc_addr) };
                let free_fn: runtime::native::RnxFreeFn = unsafe { std::mem::transmute(free_addr) };
                unsafe { runtime::native::rnx_set_allocator(Some(alloc_fn), Some(free_fn)) };
            }
        }
        // Holds this module's code mapped for the duration of the call, and
        // covers any worker this call detaches.
        let _residency = runtime::native::JitResidency::enter(self.epoch);
        let fv = self
            .funcs
            .get(name)
            .copied()
            .ok_or_else(|| Diagnostic::new(Code::E108, format!("unknown function `{name}`")))?;
        if self.vec_rets.contains(name) {
            return Err(Diagnostic::new(
                Code::E108,
                format!("llvm entry `{name}` must return Int, not a vector"),
            ));
        }
        unsafe {
            let v = match args.len() {
                0 => {
                    let addr = {
                        let _guard = jit_lock();
                        self.engine
                            .get_function_address(&fv.get_name().to_string_lossy())
                            .map_err(|e| Diagnostic::new(Code::E108, format!("addr: {e}")))?
                    };
                    let f: JitFn0 = std::mem::transmute(addr);
                    f()
                }
                1 => {
                    let addr = {
                        let _guard = jit_lock();
                        self.engine
                            .get_function_address(&fv.get_name().to_string_lossy())
                            .map_err(|e| Diagnostic::new(Code::E108, format!("addr: {e}")))?
                    };
                    let f: JitFn1 = std::mem::transmute(addr);
                    f(args[0])
                }
                2 => {
                    let addr = {
                        let _guard = jit_lock();
                        self.engine
                            .get_function_address(&fv.get_name().to_string_lossy())
                            .map_err(|e| Diagnostic::new(Code::E108, format!("addr: {e}")))?
                    };
                    let f: JitFn2 = std::mem::transmute(addr);
                    f(args[0], args[1])
                }
                _ => return Err(Diagnostic::new(Code::E108, "llvm jit arity > 2 pending")),
            };
            if let Some((msg, start, end)) = runtime::native::take_fatal() {
                let span = diagnostics::Span { start, end };
                return Err(Diagnostic::new(Code::E108, format!("fatal: {msg}")).with_span(span));
            }
            if let Some(msg) = runtime::native::take_uncaught_message() {
                return Err(Diagnostic::new(
                    Code::E108,
                    format!("uncaught error: {msg}"),
                ));
            }
            Ok(v)
        }
    }

    #[allow(dead_code)]
    pub fn ir(&self) -> String {
        self.module.print_to_string().to_string()
    }
}

pub fn execute(lir: &Module, entry: &str) -> Result<i64, Diagnostic> {
    Ok(execute_with_map(lir, entry)?.0)
}

fn obj_local(lir: &Module, f: &Function, l: Local) -> Option<(usize, usize)> {
    match f.locals.get(l as usize) {
        Some(LirType::Obj(name)) => {
            let ci = *lir.class_index.get(&**name)?;
            Some((ci, l as usize))
        }
        _ => None,
    }
}

fn named_field(lir: &Module, f: &Function, obj: Local, field: &str) -> Option<(usize, usize)> {
    let (ci, _) = obj_local(lir, f, obj)?;
    let fi = *lir.classes[ci].field_index.get(field)?;
    Some((ci, fi))
}

const RT_NONE_TOTAL: &[&str] = &[
    "rnx_math_sqrt",
    "rnx_math_sin",
    "rnx_math_cos",
    "rnx_math_tan",
    "rnx_math_atan2",
    "rnx_math_pow",
    "rnx_math_floor",
    "rnx_math_ceil",
    "rnx_math_round",
    "rnx_math_log",
    "rnx_float_nan",
    "rnx_float_to_bits",
    "rnx_float_from_bits",
    "rnx_float_fma",
    "rnx_float32_to_bits",
    "rnx_float32_from_bits",
    "rnx_error_unbox",
];

const RT_READ_TOTAL: &[&str] = &["rnx_array_len", "rnx_string_eq", "rnx_string_cmp"];

const RT_READ_PANICKING: &[&str] = &[
    "rnx_array_get",
    "rnx_array_get_unchecked",
    "rnx_bytes_len",
    "rnx_bytes_cap",
    "rnx_bytes_data",
    "rnx_bytes_read_u8",
    "rnx_bytes_read_i8",
    "rnx_bytes_read_u16le",
    "rnx_bytes_read_u16be",
    "rnx_bytes_read_i16le",
    "rnx_bytes_read_i16be",
    "rnx_bytes_read_u32le",
    "rnx_bytes_read_u32be",
    "rnx_bytes_read_i32le",
    "rnx_bytes_read_i32be",
    "rnx_bytes_read_i64le",
    "rnx_bytes_read_i64be",
    "rnx_bytes_read_f32le",
    "rnx_bytes_read_f32be",
    "rnx_bytes_read_f64le",
    "rnx_bytes_read_f64be",
];

const RT_WRITE_TOTAL: &[&str] = &["rnx_error_set"];

const RT_READWRITE_NOFREE: &[&str] = &[
    "rnx_array_set",
    "rnx_array_set_unchecked",
    "rnx_array_pop",
    "rnx_bytes_write_u8",
    "rnx_bytes_write_u16le",
    "rnx_bytes_write_u16be",
    "rnx_bytes_write_u32le",
    "rnx_bytes_write_u32be",
    "rnx_bytes_write_u64le",
    "rnx_bytes_write_u64be",
    "rnx_bytes_write_f32le",
    "rnx_bytes_write_f32be",
    "rnx_bytes_write_f64le",
    "rnx_bytes_write_f64be",
    "rnx_bytes_copy_within",
    "rnx_string_index_of",
    "rnx_string_trim",
    "rnx_any_tag",
    "rnx_any_unbox",
    "rnx_any_unbox_heap",
    "rnx_obj_class",
    "rnx_error_class",
    "rnx_map_len",
    "rnx_genref_get",
    "rnx_genref_get_borrowed",
    "rnx_retain",
    "rnx_prng_seed",
    "rnx_prng_next",
    "rnx_sync_atomic_get",
    "rnx_sync_atomic_set",
    "rnx_sync_atomic_fetch_add",
    "rnx_sync_atomic_cas",
    "rnx_ptr_atomic_load_i64",
    "rnx_ptr_atomic_store_i64",
    "rnx_ptr_atomic_fetch_add_i64",
    "rnx_ptr_atomic_cas_i64",
    "rnx_ptr_atomic_load_i8",
    "rnx_ptr_atomic_store_i8",
    "rnx_ptr_atomic_fetch_add_i8",
    "rnx_ptr_atomic_cas_i8",
    "rnx_array_sync_from_any",
    "rnx_defer_len",
    "rnx_defer_push",
    "rnx_defer_pop",
    "rnx_error_take",
    "rnx_test_check",
    "rnx_test_event",
    "rnx_debug_live_count",
    "rnx_fs_mmap_addr",
    "rnx_fs_mmap_len",
    "rnx_file_lock",
    "rnx_file_unlock",
    "rnx_error_kind",
    "rnx_error_origin",
    "rnx_error_frame_count",
    "rnx_heap_track",
    "rnx_closure_register",
    "rnx_eq_any",
    "rnx_eq_any_str",
    "rnx_float32_to_str",
    "rnx_process_pid",
];

const RT_READWRITE_FREEING: &[&str] = &[
    "rnx_string_len",
    "rnx_string_char_code_at",
    "rnx_string_index_of_from",
    "rnx_string_slice",
    "rnx_map_get",
    "rnx_map_has",
    "rnx_gmap_len",
    "rnx_gmap_get",
    "rnx_gmap_has",
    "rnx_gmap_next_key",
    "rnx_gmap_key_at",
    "rnx_genref_create",
    "rnx_genref_invalidate",
    "rnx_sync_channel_len",
    "rnx_env_args_count",
    "rnx_env_args_get",
    "rnx_regex_capture_count",
    "rnx_regex_is_match",
    "rnx_regex_group_index",
    "rnx_error_message",
    "rnx_error_location",
    "rnx_error_backtrace",
    "rnx_type_name",
    "rnx_cpu_features",
    "rnx_cpu_has",
];

fn mark_pure_runtime_fns(context: &Context, module: &LlModule) {
    use inkwell::attributes::{Attribute, AttributeLoc};
    let flag = |name: &str| context.create_enum_attribute(Attribute::get_named_enum_kind_id(name), 0);
    let nounwind = flag("nounwind");
    let willreturn = flag("willreturn");
    let nofree = flag("nofree");
    let memory_kind = Attribute::get_named_enum_kind_id("memory");
    let memory = |lane: u64| {
        context.create_enum_attribute(memory_kind, (0..6u64).map(|loc| lane << (loc * 2)).sum())
    };
    let memory_none = memory(0);
    let memory_read = memory(1);
    let memory_write = memory(2);
    let memory_readwrite = memory(3);
    let mark = |name: &str, mem: inkwell::attributes::Attribute, wr: bool, nf: bool, nw: bool| {
        if let Some(fv) = module.get_function(name) {
            fv.add_attribute(AttributeLoc::Function, mem);
            if wr {
                fv.add_attribute(AttributeLoc::Function, willreturn);
            }
            if nf {
                fv.add_attribute(AttributeLoc::Function, nofree);
            }
            if nw {
                fv.add_attribute(AttributeLoc::Function, nounwind);
            }
        }
    };
    for name in RT_NONE_TOTAL {
        mark(name, memory_none, true, true, true);
    }
    for name in RT_READ_TOTAL {
        mark(name, memory_read, true, true, true);
    }
    for name in RT_READ_PANICKING {
        mark(name, memory_read, false, true, true);
    }
    for name in RT_WRITE_TOTAL {
        mark(name, memory_write, true, true, true);
    }
    for name in RT_READWRITE_NOFREE {
        mark(name, memory_readwrite, false, true, true);
    }
    for name in RT_READWRITE_FREEING {
        mark(name, memory_readwrite, false, false, true);
    }
    if let Some(fv) = module.get_function("rnx_alloc") {
        fv.add_attribute(AttributeLoc::Function, memory_readwrite);
        // Packed as (elemsize << 32) | argnum: allocsize(1, 0) is arg0 bytes.
        fv.add_attribute(
            AttributeLoc::Function,
            context.create_enum_attribute(Attribute::get_named_enum_kind_id("allocsize"), 1u64 << 32),
        );
        fv.add_attribute(AttributeLoc::Return, flag("noalias"));
    }
}

#[cfg(test)]
mod runtime_attr_tests {
    use super::*;

    fn decl_attrs(ir: &str, name: &str) -> String {
        let marker = format!("@{name}(");
        for line in ir.lines() {
            if line.starts_with("declare") && line.contains(&marker) {
                let mut out = line.to_string();
                if let Some(hash) = line.rfind('#') {
                    let num: String = line[hash + 1..].chars().take_while(|c| c.is_ascii_digit()).collect();
                    let want = format!("attributes #{num} =");
                    for attr_line in ir.lines() {
                        if attr_line.starts_with(&want) {
                            out.push(' ');
                            out.push_str(attr_line);
                        }
                    }
                }
                return out;
            }
        }
        panic!("no declaration for @{name} in:\n{ir}");
    }

    #[test]
    fn runtime_attr_table_marks_key_declarations() {
        let context = Context::create();
        let module = context.create_module("rtattrs");
        let i64t = context.i64_type();
        let ptr_t = context.ptr_type(inkwell::AddressSpace::default());
        for name in [
            "rnx_array_len",
            "rnx_math_sin",
            "rnx_string_eq",
            "rnx_string_len",
            "rnx_bytes_read_u16be",
            "rnx_error_set",
            "rnx_array_new",
            "rnx_black_box_i64",
            "rnx_print_i64",
        ] {
            module.add_function(name, i64t.fn_type(&[ptr_t.into()], false), None);
        }
        module.add_function(
            "rnx_alloc",
            ptr_t.fn_type(&[i64t.into(), i64t.into()], false),
            None,
        );
        mark_pure_runtime_fns(&context, &module);
        let ir = module.print_to_string().to_string();
        let len = decl_attrs(&ir, "rnx_array_len");
        assert!(len.contains("memory(read)"), "rnx_array_len: {len}");
        assert!(len.contains("willreturn"), "rnx_array_len: {len}");
        assert!(len.contains("nounwind"), "rnx_array_len: {len}");
        assert!(len.contains("nofree"), "rnx_array_len: {len}");
        let sin = decl_attrs(&ir, "rnx_math_sin");
        assert!(sin.contains("memory(none)"), "rnx_math_sin: {sin}");
        assert!(sin.contains("willreturn"), "rnx_math_sin: {sin}");
        let streq = decl_attrs(&ir, "rnx_string_eq");
        assert!(streq.contains("memory(read)"), "rnx_string_eq: {streq}");
        assert!(streq.contains("willreturn"), "rnx_string_eq: {streq}");
        let readline = decl_attrs(&ir, "rnx_bytes_read_u16be");
        assert!(readline.contains("memory(read)"), "rnx_bytes_read_u16be: {readline}");
        assert!(!readline.contains("willreturn"), "panicking read must not willreturn: {readline}");
        let strlen = decl_attrs(&ir, "rnx_string_len");
        assert!(strlen.contains("memory(readwrite)"), "rnx_string_len caches char count: {strlen}");
        assert!(!strlen.contains("memory(read)"), "rnx_string_len must not be read-only: {strlen}");
        let errset = decl_attrs(&ir, "rnx_error_set");
        assert!(errset.contains("memory(write)"), "rnx_error_set: {errset}");
        assert!(errset.contains("willreturn"), "rnx_error_set: {errset}");
        let alloc = decl_attrs(&ir, "rnx_alloc");
        assert!(alloc.contains("allocsize(1,0)"), "rnx_alloc: {alloc}");
        assert!(alloc.contains("noalias"), "rnx_alloc: {alloc}");
        for unclassified in ["rnx_array_new", "rnx_black_box_i64", "rnx_print_i64"] {
            let decl = decl_attrs(&ir, unclassified);
            for attr in ["memory(", "willreturn", "nounwind", "nofree", "allocsize", "noalias"] {
                assert!(!decl.contains(attr), "{unclassified} must stay unclassified: {decl}");
            }
        }
    }

    #[test]
    fn runtime_attr_table_has_no_duplicate_names() {
        let mut seen = std::collections::BTreeSet::new();
        for group in [
            RT_NONE_TOTAL,
            RT_READ_TOTAL,
            RT_READ_PANICKING,
            RT_WRITE_TOTAL,
            RT_READWRITE_NOFREE,
            RT_READWRITE_FREEING,
        ] {
            for name in group.iter().copied() {
                assert!(seen.insert(name), "duplicate runtime attr entry {name}");
            }
        }
        assert!(seen.insert("rnx_alloc"));
    }
}

#[cfg(test)]
mod arc_fast_path_tests {
    use super::*;

    #[test]
    fn release_fast_path_shape_in_ir() {
        let src = "class Point { let x: Int; let y: Int; init(x: Int, y: Int) { this.x = x; this.y = y; } } fn Main(): Int { let a = new Point(1, 2); let b = new Point(3, 4); b = a; return b.x + b.y; }";
        let mut module = frontend::modules::ModuleGraph::from_source(src)
            .unwrap_or_else(|e| panic!("{e}"));
        let base = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
        let diags = frontend::macros::expand_module(&mut module, base);
        assert!(diags.iter().all(|d| d.code.is_warning()), "{diags:?}");
        let diags = frontend::desugar::desugar(&mut module);
        assert!(diags.is_empty(), "{diags:?}");
        let lir = lir::lower::lower(&module).unwrap_or_else(|e| panic!("{e}"));
        let context = Context::create();
        let jit = Jit::compile(&context, &lir, "arcfast").unwrap_or_else(|e| panic!("{e}"));
        let ir = jit.ir();
        assert!(ir.contains("atomicrmw sub"), "release fast path missing:\n{ir}");
        assert!(ir.contains("fence acquire"), "acquire fence on destroy branch missing:\n{ir}");
        assert!(ir.contains("atomicrmw add"), "retain fast path missing:\n{ir}");
        assert!(ir.contains("@rnx_release("), "slow path call missing:\n{ir}");
        assert_eq!(jit.call("Main", &[]).unwrap(), 3);
    }

    #[test]
    fn local_arc_ops_emit_plain_count_updates() {
        let span = lir::instr::UNKNOWN_SPAN;
        let mut module = Module::default();
        module.classes.push(ClassDesc {
            name: "C".into(),
            type_params: Vec::new(),
            is_struct: false,
            fields: vec![FieldDesc {
                name: "x".into(),
                ty: LirType::I64,
                private: false,
                owner: "C".into(),
            }],
            field_index: BTreeMap::from([("x".into(), 0)]),
            methods: BTreeMap::new(),
            deinit: None,
            dtor: None,
            ifaces: Vec::new(),
            parent: None,
        });
        module.class_index.insert("C".into(), 0);
        module.functions.push(Function {
            name: "Main".into(),
            params: std::sync::Arc::from(Vec::new()),
            sig_params: std::sync::Arc::from(Vec::new()),
            ret: LirType::I64,
            throws: false,
            is_unsafe: false,
            method_self: false,
            is_pub: false,
            is_closure: false,
            target_features: std::sync::Arc::from(Vec::new()),
            naked: false,
            section: std::sync::Arc::from(""),
            align: 0,
            asm_export: None,
            locals: vec![LirType::Obj("C".into()), LirType::I64, LirType::I64],
            blocks: vec![Block {
                instrs: vec![
                    Instr::ObjNew {
                        span,
                        dst: 0,
                        class: 0,
                        instance_size: lir::instr::instance_size(1),
                    },
                    Instr::Const {
                        span,
                        dst: 1,
                        lit: Lit::Int(41),
                    },
                    Instr::SetField {
                        span,
                        obj: 0,
                        field: 0,
                        value: 1,
                    },
                    Instr::Retain {
                        span,
                        obj: 0,
                        local: true,
                    },
                    Instr::GetField {
                        span,
                        dst: 2,
                        obj: 0,
                        field: 0,
                    },
                    Instr::Release {
                        span,
                        obj: 0,
                        local: true,
                    },
                ],
                term: Terminator::Ret(vec![2]),
            }],
        });
        let context = Context::create();
        let jit = Jit::compile(&context, &module, "arclocal").unwrap_or_else(|e| panic!("{e}"));
        let ir = jit.ir();
        assert!(ir.contains("add i32"), "plain retain add missing:\n{ir}");
        assert!(ir.contains("add i32"), "plain release add missing:\n{ir}");
        assert!(!ir.contains("atomicrmw"), "plain local arc must not emit atomicrmw:\n{ir}");
        assert_eq!(jit.call("Main", &[]).unwrap(), 41);
    }

    #[test]
    fn retain_of_inline_any_uses_tag_dispatch() {
        let span = lir::instr::UNKNOWN_SPAN;
        let tagged_int = 0xf400_0000_0000_0029u64 as i64;
        let mut module = Module::default();
        module.functions.push(Function {
            name: "Main".into(),
            params: std::sync::Arc::from(Vec::new()),
            sig_params: std::sync::Arc::from(Vec::new()),
            ret: LirType::I64,
            throws: false,
            is_unsafe: false,
            method_self: false,
            is_pub: false,
            is_closure: false,
            target_features: std::sync::Arc::from(Vec::new()),
            naked: false,
            section: std::sync::Arc::from(""),
            align: 0,
            asm_export: None,
            locals: vec![LirType::Any, LirType::I64],
            blocks: vec![Block {
                instrs: vec![
                    Instr::Const {
                        span,
                        dst: 0,
                        lit: Lit::Int(tagged_int),
                    },
                    Instr::Retain {
                        span,
                        obj: 0,
                        local: false,
                    },
                    Instr::Const {
                        span,
                        dst: 1,
                        lit: Lit::Int(5),
                    },
                ],
                term: Terminator::Ret(vec![1]),
            }],
        });
        let context = Context::create();
        let jit = Jit::compile(&context, &module, "anyretain").unwrap_or_else(|e| panic!("{e}"));
        let ir = jit.ir();
        assert!(ir.contains("@rnx_any_retain("), "any retain missing:\n{ir}");
        assert!(!ir.contains("@rnx_retain("), "raw retain on inline Any:\n{ir}");
        assert_eq!(jit.call("Main", &[]).unwrap(), 5);
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn naked_rootasm_function_runs_without_epilogue() {
        let span = lir::instr::UNKNOWN_SPAN;
        let mut module = Module::default();
        module.functions.push(Function {
            name: "fortyOne".into(),
            params: std::sync::Arc::from(Vec::new()),
            sig_params: std::sync::Arc::from(Vec::new()),
            ret: LirType::I64,
            throws: false,
            is_unsafe: true,
            method_self: false,
            is_pub: false,
            is_closure: false,
            target_features: std::sync::Arc::from(Vec::new()),
            naked: true,
            section: std::sync::Arc::from(".text.entry"),
            align: 16,
            asm_export: Some(std::sync::Arc::from("_start")),
            locals: vec![LirType::I64; 4],
            blocks: vec![Block {
                instrs: vec![
                    Instr::Const {
                        span,
                        dst: 0,
                        lit: Lit::Int(0),
                    },
                    Instr::Const {
                        span,
                        dst: 1,
                        lit: Lit::Int(41),
                    },
                    Instr::InlineAsm(Box::new(InlineAsmData {
                        span,
                        arch: std::sync::Arc::from("x86_64"),
                        mnemonic: std::sync::Arc::from("mov"),
                        operands: vec![
                            AsmOperand::Reg {
                                idx: 0,
                                reg: 0,
                                src: 0,
                                out: 2,
                                kind: AsmRegKind::Reg,
                            },
                            AsmOperand::Imm { src: 1 },
                        ],
                        implicit_tail: 0,
                    })),
                    Instr::InlineAsm(Box::new(InlineAsmData {
                        span,
                        arch: std::sync::Arc::from("x86_64"),
                        mnemonic: std::sync::Arc::from("ret"),
                        operands: vec![],
                        implicit_tail: 0,
                    })),
                ],
                term: Terminator::Unreachable { span },
            }],
        });
        module.functions.push(Function {
            name: "Main".into(),
            params: std::sync::Arc::from(Vec::new()),
            sig_params: std::sync::Arc::from(Vec::new()),
            ret: LirType::I64,
            throws: false,
            is_unsafe: false,
            method_self: false,
            is_pub: false,
            is_closure: false,
            target_features: std::sync::Arc::from(Vec::new()),
            naked: false,
            section: std::sync::Arc::from(""),
            align: 0,
            asm_export: None,
            locals: vec![LirType::I64],
            blocks: vec![Block {
                instrs: vec![Instr::Call(Box::new(CallData {
                    span,
                    dsts: vec![0],
                    err: None,
                    target: CallTarget::Fn(0),
                    args: vec![],
                }))],
                term: Terminator::Ret(vec![0]),
            }],
        });
        module.fn_index.insert("fortyOne".into(), 0);
        module.fn_index.insert("Main".into(), 1);
        let context = Context::create();
        let jit = Jit::compile(&context, &module, "nakedroot").unwrap_or_else(|e| panic!("{e}"));
        let ir = jit.ir();
        assert!(ir.contains("naked"), "naked attribute missing:\n{ir}");
        assert!(ir.contains(".text.entry"), "section missing:\n{ir}");
        assert!(ir.contains("align 16"), "alignment missing:\n{ir}");
        assert!(ir.contains("@_start("), "export symbol missing:\n{ir}");
        assert_eq!(jit.call("Main", &[]).unwrap(), 41);
    }

}

pub fn emit_bitcode(
    lir: &Module,
    name: &str,
    entry: &str,
    opt: OptLevel,
    target: Option<&str>,
) -> Result<Vec<u8>, Diagnostic> {
    emit_bitcode_versions(lir, name, entry, opt, target, CpuVersions::Fat)
}

pub fn emit_bitcode_versions(
    lir: &Module,
    name: &str,
    entry: &str,
    opt: OptLevel,
    target: Option<&str>,
    versions: CpuVersions,
) -> Result<Vec<u8>, Diagnostic> {
    check_build(lir, entry)?;
    let context = Context::create();
    let release = opt == OptLevel::Release;
    let version = version_target_for_versions(target, release, versions);
    let (module, funcs) =
        build_module(&context, lir, name, release, None, version.as_deref(), None)?;
    rename_entry_for_glue(&funcs, entry);
    synthesize_glue(&context, &module, &funcs, lir, entry, release)?;
    let (triple_ref, machine) = make_machine(target, opt)?;
    module.set_triple(&triple_ref);
    module.set_data_layout(&machine.get_target_data().get_data_layout());
    Ok(module.write_bitcode_to_memory().as_slice().to_vec())
}

pub fn emit_object(
    lir: &Module,
    name: &str,
    entry: &str,
    opt: OptLevel,
    target: Option<&str>,
) -> Result<Vec<u8>, Diagnostic> {
    emit_object_with_debug(lir, name, entry, opt, target, None)
}

pub fn emit_object_with_debug(
    lir: &Module,
    name: &str,
    entry: &str,
    opt: OptLevel,
    target: Option<&str>,
    debug: Option<&DebugInfo>,
) -> Result<Vec<u8>, Diagnostic> {
    emit_object_with_debug_versions(lir, name, entry, opt, target, debug, CpuVersions::Fat)
}

pub fn emit_object_with_debug_versions(
    lir: &Module,
    name: &str,
    entry: &str,
    opt: OptLevel,
    target: Option<&str>,
    debug: Option<&DebugInfo>,
    versions: CpuVersions,
) -> Result<Vec<u8>, Diagnostic> {
    check_build(lir, entry)?;
    let context = Context::create();
    let release = opt == OptLevel::Release;
    let version = version_target_for_versions(target, release, versions);
    let (module, funcs) =
        build_module(&context, lir, name, release, debug, version.as_deref(), None)?;
    rename_entry_for_glue(&funcs, entry);
    synthesize_glue(&context, &module, &funcs, lir, entry, release)?;
    finish_object(&module, name, opt, target)
}

fn check_build(lir: &Module, entry: &str) -> Result<(), Diagnostic> {
    runtime::native::rnx_set_closure_epoch(0);
    for f in &lir.functions {
        check_supported(lir, f)?;
        if &*f.name == "main" && entry != "main" || &*f.name == "rnx_entry_main" || &*f.name == "rnx_init"
        {
            return Err(Diagnostic::new(
                Code::E108,
                format!("build reserves `{}`", f.name),
            ));
        }
    }
    let target_entry = lir
        .functions
        .iter()
        .find(|f| &*f.name == entry)
        .ok_or_else(|| Diagnostic::new(Code::E108, format!("unknown entry `{entry}`")))?;
    if !target_entry.params.is_empty() {
        return Err(Diagnostic::new(
            Code::E108,
            format!("build entry `{entry}` takes no arguments"),
        ));
    }
    if matches!(target_entry.ret, LirType::Vec4f | LirType::Vec4i) {
        return Err(Diagnostic::new(
            Code::E108,
            format!("build entry `{entry}` must return Int, not a vector"),
        ));
    }
    Ok(())
}

fn rename_entry_for_glue<'ctx>(funcs: &BTreeMap<Arc<str>, FunctionValue<'ctx>>, entry: &str) {
    if entry == "main" {
        funcs[entry].as_global_value().set_name("__rnx_user_main");
    }
}

fn synthesize_glue<'ctx>(
    context: &'ctx Context,
    module: &LlModule<'ctx>,
    funcs: &BTreeMap<Arc<str>, FunctionValue<'ctx>>,
    lir: &Module,
    entry: &str,
    release: bool,
) -> Result<(), Diagnostic> {
    let entry_fn = funcs[entry];
    let i64t = context.i64_type();
    let i32t = context.i32_type();
    let ptr_t = context.ptr_type(inkwell::AddressSpace::default());
    let wrapper = module.add_function("rnx_entry_main", i64t.fn_type(&[], false), None);
    let wb = context.create_builder();
    let wbb = context.append_basic_block(wrapper, "entry");
    wb.position_at_end(wbb);
    let site = wb.build_call(entry_fn, &[], "r").map_err(err)?;
    match site.try_as_basic_value() {
        ValueKind::Basic(v) => {
            wb.build_return(Some(&v)).map_err(err)?;
        }
        ValueKind::Instruction(_) => {
            return Err(Diagnostic::new(Code::E108, "build: entry returned void"));
        }
    }
    module.add_function(
        "rnx_init",
        context
            .void_type()
            .fn_type(&[i32t.into(), ptr_t.into()], false),
        None,
    );
    let init = module.get_function("rnx_init").expect("declared");
    let strict_fn = module.add_function(
        "rnx_set_assert_strict",
        context
            .void_type()
            .fn_type(&[context.bool_type().into()], false),
        None,
    );
    let reg_fn = module
        .get_function("rnx_closure_register")
        .expect("declared");
    let clo_init = module.add_function(
        "__rnx_closure_init",
        context.void_type().fn_type(&[], false),
        None,
    );
    let cbb = context.append_basic_block(clo_init, "entry");
    wb.position_at_end(cbb);
    for (i, f) in lir.functions.iter().enumerate() {
        if !f.is_closure {
            continue;
        }
        let fv = funcs.get(&*f.name).copied().ok_or_else(|| {
            Diagnostic::new(Code::E108, format!("build: missing closure `{}`", f.name))
        })?;
        let addr = wb
            .build_ptr_to_int(fv.as_global_value().as_pointer_value(), i64t, "")
            .map_err(err)?;
        let fid = i64t.const_int(runtime::native::rnx_closure_tag(i as u64), false);
        wb.build_call(reg_fn, &[fid.into(), addr.into()], "")
            .map_err(err)?;
    }
    wb.build_return(None).map_err(err)?;
    let main_fn = module.add_function(
        "main",
        i32t.fn_type(&[i32t.into(), ptr_t.into()], false),
        None,
    );
    let mbb = context.append_basic_block(main_fn, "entry");
    wb.position_at_end(mbb);
    let mut main_params = main_fn.get_param_iter();
    let argc = main_params.next().map(|v| v.into_int_value());
    let argv = main_params.next().map(|v| v.into_pointer_value());
    if let Some(handler_name) = panic_handler_fn_name(lir) {
        let setter = module.get_function("rnx_set_panic_handler").ok_or_else(|| {
            Diagnostic::new(Code::E108, "build: missing runtime `rnx_set_panic_handler`")
        })?;
        let handler_fv = funcs.get(&*handler_name).copied().ok_or_else(|| {
            Diagnostic::new(Code::E108, format!("build: missing panic handler `{handler_name}`"))
        })?;
        wb.build_call(
            setter,
            &[handler_fv.as_global_value().as_pointer_value().into()],
            "",
        )
        .map_err(err)?;
    }
    if let Some((alloc_name, free_name)) = global_allocator_fn_names(lir) {
        let setter = module.get_function("rnx_set_allocator").ok_or_else(|| {
            Diagnostic::new(Code::E108, "build: missing runtime `rnx_set_allocator`")
        })?;
        let alloc_fv = funcs.get(&*alloc_name).copied().ok_or_else(|| {
            Diagnostic::new(Code::E108, format!("build: missing global allocator `{alloc_name}`"))
        })?;
        let free_fv = funcs.get(&*free_name).copied().ok_or_else(|| {
            Diagnostic::new(Code::E108, format!("build: missing global allocator `{free_name}`"))
        })?;
        wb.build_call(
            setter,
            &[
                alloc_fv.as_global_value().as_pointer_value().into(),
                free_fv.as_global_value().as_pointer_value().into(),
            ],
            "",
        )
        .map_err(err)?;
    }
    match (argc, argv) {
        (Some(argc), Some(argv)) => {
            wb.build_call(init, &[argc.into(), argv.into()], "")
                .map_err(err)?;
        }
        _ => {
            return Err(Diagnostic::new(
                Code::E108,
                "build: main needs (argc, argv)",
            ));
        }
    }
    wb.build_call(clo_init, &[], "").map_err(err)?;
    let strict_on = context.bool_type().const_int(1, false);
    wb.build_call(strict_fn, &[strict_on.into()], "")
        .map_err(err)?;
    let site = wb.build_call(wrapper, &[], "r").map_err(err)?;
    match site.try_as_basic_value() {
        ValueKind::Basic(v) => {
            let code = wb
                .build_int_truncate(v.into_int_value(), i32t, "code")
                .map_err(err)?;
            let take_fn = module.get_function("rnx_error_take").expect("declared");
            let report_fn = module
                .get_function("rnx_report_uncaught")
                .expect("declared");
            let fatal_fn = module.get_function("rnx_report_fatal").expect("declared");
            let fatal_site = wb.build_call(fatal_fn, &[], "fatalrep").map_err(err)?;
            let fatal_code = match fatal_site.try_as_basic_value() {
                ValueKind::Basic(x) => x.into_int_value(),
                ValueKind::Instruction(_) => {
                    return Err(Diagnostic::new(
                        Code::E108,
                        "build: fatal report returned void",
                    ));
                }
            };
            let has_fatal = wb
                .build_int_compare(
                    inkwell::IntPredicate::NE,
                    fatal_code,
                    i32t.const_zero(),
                    "hasfatal",
                )
                .map_err(err)?;
            let fatal_bb = context.append_basic_block(main_fn, "fatal");
            let nofatal_bb = context.append_basic_block(main_fn, "nofatal");
            wb.build_conditional_branch(has_fatal, fatal_bb, nofatal_bb)
                .map_err(err)?;
            wb.position_at_end(fatal_bb);
            let one = i32t.const_int(1, false);
            wb.build_return(Some(&one)).map_err(err)?;
            wb.position_at_end(nofatal_bb);
            let take_site = wb.build_call(take_fn, &[], "errtake").map_err(err)?;
            let pending = match take_site.try_as_basic_value() {
                ValueKind::Basic(x) => x.into_int_value(),
                ValueKind::Instruction(_) => {
                    return Err(Diagnostic::new(
                        Code::E108,
                        "build: error take returned void",
                    ));
                }
            };
            let has_err = wb
                .build_int_compare(
                    inkwell::IntPredicate::NE,
                    pending,
                    i64t.const_zero(),
                    "haserr",
                )
                .map_err(err)?;
            let err_bb = context.append_basic_block(main_fn, "uncaught");
            let ok_bb = context.append_basic_block(main_fn, "ok");
            wb.build_conditional_branch(has_err, err_bb, ok_bb)
                .map_err(err)?;
            wb.position_at_end(err_bb);
            let rep_site = wb
                .build_call(report_fn, &[pending.into()], "rep")
                .map_err(err)?;
            match rep_site.try_as_basic_value() {
                ValueKind::Basic(x) => {
                    wb.build_return(Some(&x)).map_err(err)?;
                }
                ValueKind::Instruction(_) => {
                    return Err(Diagnostic::new(Code::E108, "build: report returned void"));
                }
            }
            wb.position_at_end(ok_bb);
            wb.build_return(Some(&code)).map_err(err)?;
        }
        ValueKind::Instruction(_) => {
            return Err(Diagnostic::new(Code::E108, "build: entry returned void"));
        }
    }
    if release {
        let macho = sysroot::target::active_target_ref().object == sysroot::target::ObjectFormat::MachO;
        if macho {
            wrapper.set_section(Some("__TEXT,__text"));
            main_fn.set_section(Some("__TEXT,__text"));
            init.set_section(Some("__TEXT,__text"));
            clo_init.set_section(Some("__TEXT,__text"));
        } else {
            wrapper.set_section(Some(".text.rnx_entry_main"));
            main_fn.set_section(Some(".text.main"));
            init.set_section(Some(".text.rnx_init"));
            clo_init.set_section(Some(".text.rnx_closure_init"));
        }
    }
    Ok(())
}

pub const CGU_THRESHOLD: usize = 64;
pub const MAX_CONCURRENT_UNITS: usize = 16;
pub const CGU_MAX_UNITS: usize = 16;
pub const CGU_MIN_FUNCTIONS: usize = 16;
pub const CGU_MIN_INSTRUCTIONS: usize = 512;
pub const CGU_HEAVY_MIN_FUNCTIONS: usize = 4;
pub const CGU_HEAVY_INSTRUCTIONS: usize = 2048;
pub const CGU_TARGET_WEIGHT_PER_UNIT: usize = 256;
pub const CGU_TARGET_FUNCTIONS_PER_UNIT: usize = 16;
pub const CGU_EST_UNIT_BYTES_DEV: u64 = 128 * 1024 * 1024;
pub const CGU_EST_UNIT_BYTES_RELEASE: u64 = 256 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CguPlan {
    pub units: Vec<Vec<usize>>,
    pub unit_weights: Vec<usize>,
    pub total_weight: usize,
    pub concurrency: usize,
}

pub fn cgu_fn_weight(f: &Function) -> usize {
    let mut weight = 1usize;
    for block in &f.blocks {
        weight = weight.saturating_add(block.instrs.len()).saturating_add(1);
    }
    weight
}

pub fn should_use_cgus(fn_count: usize, total_weight: usize) -> bool {
    fn_count >= CGU_THRESHOLD
        || (fn_count >= CGU_MIN_FUNCTIONS && total_weight >= CGU_MIN_INSTRUCTIONS)
        || (fn_count >= CGU_HEAVY_MIN_FUNCTIONS && total_weight >= CGU_HEAVY_INSTRUCTIONS)
}

pub fn planned_cgu_count(fn_count: usize, total_weight: usize) -> usize {
    if fn_count == 0 || !should_use_cgus(fn_count, total_weight) {
        return 1;
    }
    let by_weight = total_weight.div_ceil(CGU_TARGET_WEIGHT_PER_UNIT);
    let by_fns = fn_count.div_ceil(CGU_TARGET_FUNCTIONS_PER_UNIT);
    by_weight.max(by_fns).max(2).min(CGU_MAX_UNITS).min(fn_count)
}

fn stable_cgu_hash(name: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.as_bytes() {
        h ^= u64::from(*byte);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h ^= h >> 29;
    h = h.wrapping_mul(0x8803_550f_21e2_6d3d);
    h ^= h >> 32;
    h
}

pub fn cgu_memory_concurrency(total_memory_bytes: Option<u64>, est_unit_bytes: u64) -> usize {
    let Some(total) = total_memory_bytes.filter(|t| *t > 0) else {
        return MAX_CONCURRENT_UNITS;
    };
    if est_unit_bytes == 0 {
        return MAX_CONCURRENT_UNITS;
    }
    let budget = (total / 2).min(8 * 1024 * 1024 * 1024);
    ((budget / est_unit_bytes).max(1)).min(MAX_CONCURRENT_UNITS as u64) as usize
}

#[cfg(target_os = "linux")]
fn host_total_memory_bytes() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
            return Some(kb.saturating_mul(1024));
        }
    }
    None
}

#[cfg(not(target_os = "linux"))]
fn host_total_memory_bytes() -> Option<u64> {
    None
}

pub fn cgu_concurrency_with_limits(
    requested_jobs: usize,
    unit_count: usize,
    available: usize,
    memory: usize,
) -> usize {
    if requested_jobs <= 1 || unit_count <= 1 {
        return 1;
    }
    requested_jobs
        .min(MAX_CONCURRENT_UNITS)
        .min(available.max(1))
        .min(unit_count)
        .min(memory.max(1))
        .max(1)
}

pub fn effective_cgu_concurrency(
    requested_jobs: usize,
    unit_count: usize,
    opt: OptLevel,
) -> usize {
    let available = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let est = match opt {
        OptLevel::Dev => CGU_EST_UNIT_BYTES_DEV,
        OptLevel::Release => CGU_EST_UNIT_BYTES_RELEASE,
    };
    let by_mem = cgu_memory_concurrency(host_total_memory_bytes(), est);
    cgu_concurrency_with_limits(requested_jobs, unit_count, available, by_mem)
}

pub fn plan_cgus(lir: &Module, requested_jobs: usize, opt: OptLevel) -> CguPlan {
    let weights: Vec<usize> = lir.functions.iter().map(cgu_fn_weight).collect();
    let total_weight: usize = weights
        .iter()
        .fold(0usize, |acc, w| acc.saturating_add(*w));
    let count = planned_cgu_count(lir.functions.len(), total_weight);
    if count <= 1 {
        return CguPlan {
            units: vec![(0..lir.functions.len()).collect()],
            unit_weights: vec![total_weight],
            total_weight,
            concurrency: 1,
        };
    }
    let mut buckets: Vec<Vec<usize>> = vec![Vec::new(); count];
    for (i, f) in lir.functions.iter().enumerate() {
        let bucket = (stable_cgu_hash(&f.name) % count as u64) as usize;
        buckets[bucket].push(i);
    }
    let mut units: Vec<Vec<usize>> = Vec::new();
    let mut unit_weights: Vec<usize> = Vec::new();
    for bucket in buckets {
        if bucket.is_empty() {
            continue;
        }
        let mut members = bucket;
        members.sort_unstable();
        unit_weights.push(
            members
                .iter()
                .fold(0usize, |acc, &i| acc.saturating_add(weights[i])),
        );
        units.push(members);
    }
    if units.is_empty() {
        units.push(Vec::new());
        unit_weights.push(0);
    }
    let concurrency = effective_cgu_concurrency(requested_jobs, units.len(), opt);
    CguPlan {
        units,
        unit_weights,
        total_weight,
        concurrency,
    }
}

fn cgu_task_order(plan: &CguPlan, missing: &[usize]) -> Vec<usize> {
    let mut order: Vec<usize> = missing.to_vec();
    order.sort_by(|&a, &b| {
        plan.unit_weights[b]
            .cmp(&plan.unit_weights[a])
            .then_with(|| a.cmp(&b))
    });
    order
}

fn run_cgu_queue<F>(
    tasks: &[usize],
    concurrency: usize,
    job: F,
) -> Result<Vec<(usize, Vec<u8>)>, Diagnostic>
where
    F: Fn(usize) -> Result<Vec<u8>, Diagnostic> + Sync,
{
    if tasks.is_empty() {
        return Ok(Vec::new());
    }
    let workers = concurrency.max(1).min(tasks.len());
    if workers == 1 {
        let mut done = Vec::with_capacity(tasks.len());
        for &unit in tasks {
            done.push((unit, job(unit)?));
        }
        return Ok(done);
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let failed = std::sync::atomic::AtomicBool::new(false);
    let panicked = std::sync::atomic::AtomicBool::new(false);
    let results: std::sync::Mutex<Vec<(usize, Vec<u8>)>> = std::sync::Mutex::new(Vec::new());
    let errors: std::sync::Mutex<Vec<(usize, Diagnostic)>> = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|s| {
        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            let next = &next;
            let failed = &failed;
            let results = &results;
            let errors = &errors;
            let job = &job;
            handles.push(s.spawn(move || {
                loop {
                    if failed.load(std::sync::atomic::Ordering::Relaxed) {
                        break;
                    }
                    let idx = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if idx >= tasks.len() {
                        break;
                    }
                    let unit = tasks[idx];
                    match job(unit) {
                        Ok(bytes) => {
                            results
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .push((unit, bytes));
                        }
                        Err(e) => {
                            errors
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .push((unit, e));
                            failed.store(true, std::sync::atomic::Ordering::Relaxed);
                            break;
                        }
                    }
                }
            }));
        }
        for handle in handles {
            if handle.join().is_err() {
                panicked.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
    });
    let mut errs = errors.into_inner().unwrap_or_else(|e| e.into_inner());
    if !errs.is_empty() {
        errs.sort_by(|a, b| a.0.cmp(&b.0));
        return Err(errs.remove(0).1);
    }
    if panicked.load(std::sync::atomic::Ordering::Relaxed) {
        return Err(Diagnostic::new(Code::E108, "cgu worker failed"));
    }
    Ok(results.into_inner().unwrap_or_else(|e| e.into_inner()))
}

fn assemble_cgu_slots(slots: Vec<Option<Vec<u8>>>) -> Result<Vec<Vec<u8>>, Diagnostic> {
    let mut out = Vec::with_capacity(slots.len());
    for slot in slots {
        match slot {
            Some(bytes) => out.push(bytes),
            None => return Err(Diagnostic::new(Code::E108, "cgu worker failed")),
        }
    }
    Ok(out)
}

// LLVM contexts are never shared across threads: the pool hands out one
// owned Context at a time, and each unit returns its context only after
// its module is destroyed. Exactly one context per worker at a time, as
// before; reuse across units just skips re-allocation. (Sharing one
// TargetMachine across threads was tried and reverted: concurrent
// emission on a single machine corrupts LLVM state here - duplicate
// symbols, then double-free - so each unit keeps its own machine, the
// rustc-per-CGU pattern.)
static CONTEXT_POOL: std::sync::Mutex<Vec<Context>> = std::sync::Mutex::new(Vec::new());
const CONTEXT_POOL_CAP: usize = 64;

fn acquire_context() -> Context {
    CONTEXT_POOL
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pop()
        .unwrap_or_else(Context::create)
}

fn release_context(context: Context) {
    let mut pool = CONTEXT_POOL.lock().unwrap_or_else(|e| e.into_inner());
    if pool.len() < CONTEXT_POOL_CAP {
        pool.push(context);
    }
}

fn emit_unit(
    lir: &Module,
    name: &str,
    entry: &str,
    opt: OptLevel,
    target: Option<&str>,
    debug: Option<&DebugInfo>,
    versions: CpuVersions,
    define: &BTreeSet<usize>,
    with_glue: bool,
    used_foreign: &BTreeSet<(Arc<str>, Arc<str>)>,
) -> Result<Vec<u8>, Diagnostic> {
    let context = acquire_context();
    let result = (|| {
        let release = opt == OptLevel::Release;
        let version = version_target_for_versions(target, release, versions);
        let (module, funcs) = build_module_subset(
            &context,
            lir,
            name,
            release,
            debug,
            Some(define),
            version.as_deref(),
            Some(used_foreign),
        )?;
        // Every unit renames a user `main`: the definition lives in exactly one
        // unit while unit 0 calls it, so all must agree on `__rnx_user_main`.
        rename_entry_for_glue(&funcs, entry);
        if with_glue {
            synthesize_glue(&context, &module, &funcs, lir, entry, release)?;
        }
        finish_object(&module, name, opt, target)
    })();
    release_context(context);
    result
}

/// Partition the optimized LIR program into planned function groups and emit
/// one object per group. Unit 0 also holds the entry glue; cross-unit calls
/// resolve at link as ordinary externals. Results stay in plan order, so the
/// objects are identical for every requested parallelism: `units` bounds how
/// many units run at once, never how the program is partitioned.
pub fn emit_objects(
    lir: &Module,
    name: &str,
    entry: &str,
    opt: OptLevel,
    target: Option<&str>,
    debug: Option<&DebugInfo>,
    units: usize,
) -> Result<Vec<Vec<u8>>, Diagnostic> {
    emit_objects_versions(lir, name, entry, opt, target, debug, units, CpuVersions::Fat)
}

pub fn emit_objects_versions(
    lir: &Module,
    name: &str,
    entry: &str,
    opt: OptLevel,
    target: Option<&str>,
    debug: Option<&DebugInfo>,
    units: usize,
    versions: CpuVersions,
) -> Result<Vec<Vec<u8>>, Diagnostic> {
    let plan = plan_cgus(lir, units, opt);
    if plan.units.len() <= 1 {
        return Ok(vec![emit_object_with_debug_versions(
            lir, name, entry, opt, target, debug, versions,
        )?]);
    }
    check_build(lir, entry)?;
    let used_foreign = lir::instr::used_native_symbols_pairs(lir);
    let used_foreign = &used_foreign;
    let order = cgu_task_order(&plan, &(0..plan.units.len()).collect::<Vec<_>>());
    let fresh = run_cgu_queue(&order, plan.concurrency, |unit| {
        let define: BTreeSet<usize> = plan.units[unit].iter().copied().collect();
        let unit_name = format!("{name}.{unit}");
        emit_unit(
            lir,
            &unit_name,
            entry,
            opt,
            target,
            debug,
            versions,
            &define,
            unit == 0,
            used_foreign,
        )
    })?;
    let mut slots: Vec<Option<Vec<u8>>> = Vec::new();
    slots.resize_with(plan.units.len(), || None);
    for (unit, bytes) in fresh {
        slots[unit] = Some(bytes);
    }
    assemble_cgu_slots(slots)
}

pub struct ObjectCache<'a> {
    pub module_hash: &'a str,
    pub toolchain_hash: &'a str,
    pub lookup: &'a dyn Fn(&str) -> Option<Vec<u8>>,
    pub store: &'a dyn Fn(&str, &[u8]),
}

pub fn profile_str(opt: OptLevel) -> &'static str {
    match opt {
        OptLevel::Dev => "dev",
        OptLevel::Release => "release",
    }
}

pub fn unit_hash(
    lir: &Module,
    define: Option<&BTreeSet<usize>>,
    entry: &str,
    opt: OptLevel,
    target: Option<&str>,
    debug: Option<&DebugInfo>,
    glue: bool,
    module_name: &str,
) -> String {
    unit_hash_versions(lir, define, entry, opt, target, debug, glue, module_name, CpuVersions::Fat)
}

pub fn unit_hash_versions(
    lir: &Module,
    define: Option<&BTreeSet<usize>>,
    entry: &str,
    opt: OptLevel,
    target: Option<&str>,
    debug: Option<&DebugInfo>,
    glue: bool,
    module_name: &str,
    versions: CpuVersions,
) -> String {
    let mut parts: Vec<Vec<u8>> = Vec::new();
    parts.push(b"rnx-unit-v5".to_vec());
    parts.push(module_name.as_bytes().to_vec());
    parts.push(vec![match opt {
        OptLevel::Dev => 0,
        OptLevel::Release => 1,
    }]);
    parts.push(vec![match versions {
        CpuVersions::Fat => 1,
        CpuVersions::Baseline => 0,
    }]);
    parts.push(target.unwrap_or("host").as_bytes().to_vec());
    parts.push(entry.as_bytes().to_vec());
    parts.push(vec![u8::from(glue)]);
    match debug {
        None => parts.push(b"nodebug".to_vec()),
        Some(info) => {
            parts.push(b"debug".to_vec());
            parts.push(info.file.as_bytes().to_vec());
            parts.push(info.dir.as_bytes().to_vec());
        }
    }
    let mut members: Vec<usize> = match define {
        Some(d) => d
            .iter()
            .copied()
            .filter(|i| *i < lir.functions.len())
            .collect(),
        None => (0..lir.functions.len()).collect(),
    };
    // Hash membership by function name, not position: fn_hash covers each
    // body (raw callee indices included) and module_hash covers global index
    // assignment, so inserting an unrelated function keeps this unit valid.
    members.sort_by(|&a, &b| {
        lir.functions[a]
            .name
            .cmp(&lir.functions[b].name)
            .then_with(|| a.cmp(&b))
    });
    parts.push((members.len() as u64).to_le_bytes().to_vec());
    for i in &members {
        let f = &lir.functions[*i];
        parts.push(f.name.as_bytes().to_vec());
        match debug.and_then(|info| info.lines.get(&*f.name)) {
            Some((line, col)) => {
                parts.push(b"dbg".to_vec());
                parts.push(line.to_le_bytes().to_vec());
                parts.push(col.to_le_bytes().to_vec());
            }
            None => parts.push(b"nodbg".to_vec()),
        }
        parts.push(lir::codegen_hash::fn_hash(f).into_bytes());
    }
    let refs: Vec<&[u8]> = parts.iter().map(|p| p.as_slice()).collect();
    frontend::cache::fingerprint_hex(&refs)
}

pub fn cache_key(profile: &str, module_hash: &str, toolchain_hash: &str, unit: &str) -> String {
    format!("{profile}/{module_hash}/{toolchain_hash}/{unit}")
}

fn unit_cache_key(
    cache: &ObjectCache,
    lir: &Module,
    define: Option<&BTreeSet<usize>>,
    entry: &str,
    opt: OptLevel,
    target: Option<&str>,
    debug: Option<&DebugInfo>,
    glue: bool,
    name: &str,
    versions: CpuVersions,
) -> String {
    cache_key(
        profile_str(opt),
        cache.module_hash,
        cache.toolchain_hash,
        &unit_hash_versions(lir, define, entry, opt, target, debug, glue, name, versions),
    )
}

pub fn emit_object_cached(
    lir: &Module,
    name: &str,
    entry: &str,
    opt: OptLevel,
    target: Option<&str>,
    debug: Option<&DebugInfo>,
    cache: &ObjectCache,
) -> Result<Vec<u8>, Diagnostic> {
    emit_object_cached_versions(lir, name, entry, opt, target, debug, cache, CpuVersions::Fat)
}

pub fn emit_object_cached_versions(
    lir: &Module,
    name: &str,
    entry: &str,
    opt: OptLevel,
    target: Option<&str>,
    debug: Option<&DebugInfo>,
    cache: &ObjectCache,
    versions: CpuVersions,
) -> Result<Vec<u8>, Diagnostic> {
    let key = unit_cache_key(cache, lir, None, entry, opt, target, debug, true, name, versions);
    if let Some(bytes) = (cache.lookup)(&key) {
        return Ok(bytes);
    }
    let bytes = emit_object_with_debug_versions(lir, name, entry, opt, target, debug, versions)?;
    (cache.store)(&key, &bytes);
    Ok(bytes)
}

pub fn emit_objects_cached(
    lir: &Module,
    name: &str,
    entry: &str,
    opt: OptLevel,
    target: Option<&str>,
    debug: Option<&DebugInfo>,
    units: usize,
    cache: Option<&ObjectCache>,
) -> Result<Vec<Vec<u8>>, Diagnostic> {
    emit_objects_cached_versions(lir, name, entry, opt, target, debug, units, cache, CpuVersions::Fat)
}

pub fn emit_objects_cached_versions(
    lir: &Module,
    name: &str,
    entry: &str,
    opt: OptLevel,
    target: Option<&str>,
    debug: Option<&DebugInfo>,
    units: usize,
    cache: Option<&ObjectCache>,
    versions: CpuVersions,
) -> Result<Vec<Vec<u8>>, Diagnostic> {
    let Some(cache) = cache else {
        return emit_objects_versions(lir, name, entry, opt, target, debug, units, versions);
    };
    let plan = plan_cgus(lir, units, opt);
    if plan.units.len() <= 1 {
        return Ok(vec![emit_object_cached_versions(
            lir, name, entry, opt, target, debug, cache, versions,
        )?]);
    }
    check_build(lir, entry)?;
    let count = plan.units.len();
    let mut keys = Vec::with_capacity(count);
    for (unit, members) in plan.units.iter().enumerate() {
        let define: BTreeSet<usize> = members.iter().copied().collect();
        keys.push(unit_cache_key(
            cache,
            lir,
            Some(&define),
            entry,
            opt,
            target,
            debug,
            unit == 0,
            name,
            versions,
        ));
    }
    let mut slots: Vec<Option<Vec<u8>>> = Vec::with_capacity(count);
    for key in &keys {
        slots.push((cache.lookup)(key));
    }
    let missing: Vec<usize> = (0..count).filter(|u| slots[*u].is_none()).collect();
    let used_foreign = lir::instr::used_native_symbols_pairs(lir);
    let used_foreign = &used_foreign;
    let order = cgu_task_order(&plan, &missing);
    let mut fresh = run_cgu_queue(&order, plan.concurrency, |unit| {
        let define: BTreeSet<usize> = plan.units[unit].iter().copied().collect();
        let unit_name = format!("{name}.{unit}");
        emit_unit(
            lir,
            &unit_name,
            entry,
            opt,
            target,
            debug,
            versions,
            &define,
            unit == 0,
            used_foreign,
        )
    })?;
    fresh.sort_by_key(|(unit, _)| *unit);
    for (unit, bytes) in fresh {
        (cache.store)(&keys[unit], &bytes);
        slots[unit] = Some(bytes);
    }
    assemble_cgu_slots(slots)
}

pub fn baseline_cpu_for(triple: &str) -> (String, String) {
    if triple.starts_with("x86_64") {
        ("x86-64".to_string(), String::new())
    } else {
        ("generic".to_string(), String::new())
    }
}

pub fn host_triple_str() -> &'static str {
    host_info()
}

pub fn version_target_for(target: Option<&str>, release: bool) -> Option<String> {
    version_target_for_versions(target, release, CpuVersions::Fat)
}

pub fn version_target_for_versions(
    target: Option<&str>,
    release: bool,
    versions: CpuVersions,
) -> Option<String> {
    if !release || versions == CpuVersions::Baseline {
        return None;
    }
    let t = target.unwrap_or_else(|| host_triple_str());
    version::triple_versions(t).then(|| t.to_string())
}

static LLVM_TARGETS: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();

fn ensure_targets() -> Result<(), Diagnostic> {
    use inkwell::targets::{InitializationConfig, Target};
    LLVM_TARGETS
        .get_or_init(|| {
            let config = InitializationConfig::default();
            Target::initialize_x86(&config);
            Target::initialize_aarch64(&config);
            Target::initialize_webassembly(&config);
            Ok(())
        })
        .clone()
        .map_err(|message| Diagnostic::new(Code::E108, format!("llvm: {message}")))
}

// Process-global host triple, queried once: every unit machine for
// a host build uses the same triple. The CPU and feature set are the
// fixed portable baseline from `baseline_cpu_for`, never the host CPU,
// so identical inputs emit identical bytes on any build machine.
static HOST_INFO: std::sync::OnceLock<String> = std::sync::OnceLock::new();

fn host_info() -> &'static String {
    HOST_INFO.get_or_init(|| {
        let _ = ensure_targets();
        TargetMachine::get_default_triple()
            .as_str()
            .to_string_lossy()
            .into_owned()
    })
}

fn cpu_for(triple: &str) -> (String, String) {
    match sysroot::target::Target::parse(triple) {
        Ok(target) => (target.cpu.model, target.cpu.features),
        Err(_) => baseline_cpu_for(triple),
    }
}

fn make_machine(
    triple: Option<&str>,
    opt: OptLevel,
) -> Result<(inkwell::targets::TargetTriple, TargetMachine), Diagnostic> {
    use inkwell::OptimizationLevel;
    use inkwell::targets::{CodeModel, RelocMode, Target, TargetTriple};
    ensure_targets()?;
    let triple_ref = match triple {
        Some(t) => TargetTriple::create(t),
        None => TargetTriple::create(host_info()),
    };
    let target = Target::from_triple(&triple_ref)
        .map_err(|e| Diagnostic::new(Code::E108, format!("llvm target: {e}")))?;
    let level = match opt {
        OptLevel::Dev => OptimizationLevel::None,
        OptLevel::Release => OptimizationLevel::Aggressive,
    };
    let (cpu, features) = match triple {
        Some(t) => cpu_for(t),
        None => baseline_cpu_for(host_info()),
    };
    // A wasm object always ends up inside one final module, so position
    // independence buys nothing and costs the linker a per-object
    // `__memory_base` global. Emit absolute addresses like rustc does for
    // the runtime archive; every other target keeps PIC.
    let reloc = match triple {
        Some(t) if t.starts_with("wasm32") => RelocMode::Static,
        _ => RelocMode::PIC,
    };
    let machine = target
        .create_target_machine(
            &triple_ref,
            &cpu,
            &features,
            level,
            reloc,
            CodeModel::Default,
        )
        .ok_or_else(|| Diagnostic::new(Code::E108, "llvm: no target machine"))?;
    Ok((triple_ref, machine))
}

pub fn optimized_ir(lir: &Module, name: &str) -> Result<String, Diagnostic> {
    let context = Context::create();
    let (module, _) = build_module(&context, lir, name, true, None, None, None)?;
    let (triple_ref, machine) = make_machine(None, OptLevel::Release)?;
    module.set_triple(&triple_ref);
    module.set_data_layout(&machine.get_target_data().get_data_layout());
    {
        use inkwell::passes::PassBuilderOptions;
        module
            .run_passes("default<O3>", &machine, PassBuilderOptions::create())
            .map_err(|e| Diagnostic::new(Code::E108, format!("llvm O3 passes: {e}")))?;
        module.verify().map_err(|e| {
            Diagnostic::new(
                Code::E108,
                format!("llvm verify after O3 for `{name}`: {e}"),
            )
        })?;
    }
    Ok(module.print_to_string().to_string())
}

pub fn release_ir(lir: &Module, name: &str, version: Option<&str>) -> Result<String, Diagnostic> {
    let context = Context::create();
    let (module, _) = build_module(&context, lir, name, true, None, version, None)?;
    let (triple_ref, machine) = make_machine(None, OptLevel::Release)?;
    module.set_triple(&triple_ref);
    module.set_data_layout(&machine.get_target_data().get_data_layout());
    Ok(module.print_to_string().to_string())
}

fn finish_object(
    module: &LlModule,
    name: &str,
    opt: OptLevel,
    triple: Option<&str>,
) -> Result<Vec<u8>, Diagnostic> {
    use inkwell::targets::FileType;
    let release = opt == OptLevel::Release;
    let (triple_ref, machine) = make_machine(triple, opt)?;
    module.set_triple(&triple_ref);
    module.set_data_layout(&machine.get_target_data().get_data_layout());
    if release {
        use inkwell::passes::PassBuilderOptions;
        module
            .run_passes("default<O3>", &machine, PassBuilderOptions::create())
            .map_err(|e| Diagnostic::new(Code::E108, format!("llvm O3 passes: {e}")))?;
        let bundles = version::bundles_for_triple(triple.unwrap_or_else(|| host_triple_str()));
        version::dedupe_clones(module, bundles);
        module.verify().map_err(|e| {
            Diagnostic::new(
                Code::E108,
                format!("llvm verify after O3 for `{name}`: {e}"),
            )
        })?;
    }
    let buffer = machine
        .write_to_memory_buffer(&module, FileType::Object)
        .map_err(|e| Diagnostic::new(Code::E108, format!("llvm object emit: {e}")))?;
    Ok(buffer.as_slice().to_vec())
}

pub fn emit_library(
    lir: &Module,
    name: &str,
    opt: OptLevel,
    target: Option<&str>,
) -> Result<Vec<u8>, Diagnostic> {
    emit_library_with_debug(lir, name, opt, target, None, "")
}

pub fn emit_library_with_debug(
    lir: &Module,
    name: &str,
    opt: OptLevel,
    target: Option<&str>,
    debug: Option<&DebugInfo>,
    lib_prefix: &str,
) -> Result<Vec<u8>, Diagnostic> {
    emit_library_with_debug_versions(lir, name, opt, target, debug, lib_prefix, CpuVersions::Fat)
}

pub fn emit_library_with_debug_versions(
    lir: &Module,
    name: &str,
    opt: OptLevel,
    target: Option<&str>,
    debug: Option<&DebugInfo>,
    lib_prefix: &str,
    versions: CpuVersions,
) -> Result<Vec<u8>, Diagnostic> {
    runtime::native::rnx_set_closure_epoch(0);
    for f in &lir.functions {
        check_supported(lir, f)?;
        if &*f.name == "main" || &*f.name == "rnx_entry_main" || &*f.name == "rnx_init" {
            return Err(Diagnostic::new(
                Code::E108,
                format!("build reserves `{}`", f.name),
            ));
        }
    }
    let release = opt == OptLevel::Release;
    let context = Context::create();
    let version = version_target_for_versions(target, release, versions);
    let (module, funcs) =
        build_module(&context, lir, name, release, debug, version.as_deref(), None)?;
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let ptr_t = context.ptr_type(inkwell::AddressSpace::default());
    let void_t = context.void_type();
    let ensure_init = decl_helper(&module, "rnx_ensure_init", void_t.fn_type(&[], false));
    let export_push = decl_helper(
        &module,
        "rnx_export_push",
        void_t.fn_type(&[ptr_t.into()], false),
    );
    let export_pop = decl_helper(&module, "rnx_export_pop", void_t.fn_type(&[], false));
    let export_clear = decl_helper(&module, "rnx_export_clear", void_t.fn_type(&[], false));
    let export_drain = decl_helper(
        &module,
        "rnx_export_drain",
        context.i8_type().fn_type(&[], false),
    );
    let setjmp_fn = decl_helper(
        &module,
        "_setjmp",
        context.i32_type().fn_type(&[ptr_t.into()], false),
    );
    {
        use inkwell::attributes::{Attribute, AttributeLoc};
        let twice =
            context.create_enum_attribute(Attribute::get_named_enum_kind_id("returns_twice"), 0);
        setjmp_fn.add_attribute(AttributeLoc::Function, twice);
    }
    let from_cstr = decl_helper(
        &module,
        "rnx_string_from_cstr",
        ptr_t.fn_type(&[ptr_t.into()], false),
    );
    let release_str = decl_helper(
        &module,
        "rnx_release_str",
        void_t.fn_type(&[ptr_t.into()], false),
    );
    let helpers = CWrapperHelpers {
        ensure_init,
        export_push,
        export_pop,
        export_clear,
        export_drain,
        setjmp_fn,
        from_cstr,
        release_str,
    };
    for (fi, f) in lir.functions.iter().enumerate() {
        if !f.is_pub {
            continue;
        }
        let short = f.name.rsplit('.').next().unwrap_or(&f.name).to_string();
        if seen.insert(short.clone(), fi).is_some() {
            return Err(Diagnostic::new(
                Code::E108,
                format!("duplicate C export `{short}`"),
            ));
        }
        validate_c_export(f, &short)?;
        let internal = funcs[&*f.name];
        let sanitized: String = short
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        internal
            .as_global_value()
            .set_name(&format!("__rnx_impl_{fi}_{sanitized}"));
        internal.set_linkage(inkwell::module::Linkage::Internal);
        let symbol = if lib_prefix.is_empty() {
            short.clone()
        } else {
            format!("{lib_prefix}_{short}")
        };
        emit_c_wrapper(
            &context, &module, &helpers, internal, &short, &symbol, &f.params, &f.ret, release,
        )?;
    }
    for (fi, f) in lir.functions.iter().enumerate() {
        if f.is_pub {
            continue;
        }
        if let Some(fv) = funcs.get(&*f.name) {
            let _ = fi;
            fv.set_linkage(inkwell::module::Linkage::Internal);
        }
    }
    finish_object(&module, name, opt, target)
}

fn decl_helper<'ctx>(
    module: &LlModule<'ctx>,
    name: &str,
    ty: inkwell::types::FunctionType<'ctx>,
) -> FunctionValue<'ctx> {
    module
        .get_function(name)
        .unwrap_or_else(|| module.add_function(name, ty, None))
}

fn validate_c_export(f: &Function, short: &str) -> Result<(), Diagnostic> {
    if f.throws {
        return Err(Diagnostic::new(
            Code::E108,
            format!("pub fn `{short}` cannot throw in --lib mode"),
        ));
    }
    if f.method_self {
        return Err(Diagnostic::new(
            Code::E108,
            format!("pub methods cannot be C exports (`{short}`)"),
        ));
    }
    for (i, p) in f.params.iter().enumerate() {
        let ok = matches!(
            p,
            LirType::I64 | LirType::U64 | LirType::I8 | LirType::F64(_) | LirType::F32(_) | LirType::Bool | LirType::Str
        ) || matches!(p, LirType::Pointer(inner) if matches!(inner.as_ref(), LirType::I8));
        if !ok {
            return Err(Diagnostic::new(
                Code::E108,
                format!("pub fn `{short}` param {i} has non-C-ABI type"),
            ));
        }
    }
    if !matches!(
        f.ret,
        LirType::I64 | LirType::U64 | LirType::I8 | LirType::F64(_) | LirType::F32(_) | LirType::Bool | LirType::Void
    ) {
        return Err(Diagnostic::new(
            Code::E108,
            format!("pub fn `{short}` has non-C-ABI return type"),
        ));
    }
    Ok(())
}

struct CWrapperHelpers<'ctx> {
    ensure_init: FunctionValue<'ctx>,
    export_push: FunctionValue<'ctx>,
    export_pop: FunctionValue<'ctx>,
    export_clear: FunctionValue<'ctx>,
    export_drain: FunctionValue<'ctx>,
    setjmp_fn: FunctionValue<'ctx>,
    from_cstr: FunctionValue<'ctx>,
    release_str: FunctionValue<'ctx>,
}

fn emit_c_wrapper<'ctx>(
    context: &'ctx Context,
    module: &LlModule<'ctx>,
    helpers: &CWrapperHelpers<'ctx>,
    internal: FunctionValue<'ctx>,
    short: &str,
    symbol: &str,
    params: &[LirType],
    ret: &LirType,
    release: bool,
) -> Result<(), Diagnostic> {
    let i64t = context.i64_type();
    let f64t = context.f64_type();
    let f32t = context.f32_type();
    let i8t = context.i8_type();
    let ptr_t = context.ptr_type(inkwell::AddressSpace::default());
    let void_t = context.void_type();
    let mut cparams: Vec<BasicMetadataTypeEnum> = Vec::with_capacity(params.len());
    for p in params {
        cparams.push(match p {
            LirType::I64 | LirType::U64 | LirType::I8 => i64t.into(),
            LirType::F64(_) => f64t.into(),
            LirType::F32(_) => f32t.into(),
            LirType::Bool => i8t.into(),
            LirType::Str => ptr_t.into(),
            LirType::Pointer(inner) if matches!(inner.as_ref(), LirType::I8) => ptr_t.into(),
            _ => {
                return Err(Diagnostic::new(
                    Code::E108,
                    format!("pub fn `{short}` has non-C-ABI param"),
                ));
            }
        });
    }
    let cty = match ret {
        LirType::I64 | LirType::U64 | LirType::I8 => i64t.fn_type(&cparams, false),
        LirType::F64(_) => f64t.fn_type(&cparams, false),
        LirType::F32(_) => f32t.fn_type(&cparams, false),
        LirType::Bool => i8t.fn_type(&cparams, false),
        LirType::Void => void_t.fn_type(&cparams, false),
        _ => {
            return Err(Diagnostic::new(
                Code::E108,
                format!("pub fn `{short}` has non-C-ABI return"),
            ));
        }
    };
    // A foreign declaration may already own this symbol name; a module cannot
    // hold a second declaration and a definition under one name, so the
    // wrapper takes a uniquified name and the foreign symbol stays external.
    let wrap = if module.get_function(symbol).is_some() {
        module.add_function(&format!("{symbol}.__rnx_wrap"), cty, None)
    } else {
        module.add_function(symbol, cty, None)
    };
    if release {
        wrap.set_section(Some(&format!(".text.{symbol}")));
    }
    let ensure_init = helpers.ensure_init;
    let export_push = helpers.export_push;
    let export_pop = helpers.export_pop;
    let export_clear = helpers.export_clear;
    let export_drain = helpers.export_drain;
    let setjmp_fn = helpers.setjmp_fn;
    let from_cstr = helpers.from_cstr;
    let release_str = helpers.release_str;
    let builder = context.create_builder();
    let entry = context.append_basic_block(wrap, "entry");
    let run_bb = context.append_basic_block(wrap, "run");
    let panic_bb = context.append_basic_block(wrap, "panic");
    builder.position_at_end(entry);
    builder.build_call(ensure_init, &[], "").map_err(err)?;
    builder.build_call(export_clear, &[], "").map_err(err)?;
    let mut args: Vec<BasicMetadataValueEnum> = Vec::with_capacity(params.len());
    let mut strings: Vec<PointerValue> = Vec::new();
    for (i, p) in params.iter().enumerate() {
        let pv = wrap.get_nth_param(i as u32).ok_or_else(|| {
            Diagnostic::new(Code::E108, format!("pub fn `{short}` missing param {i}"))
        })?;
        match p {
            LirType::I64 | LirType::U64 | LirType::I8 => args.push(pv.into()),
            LirType::F64(_) => {
                let b = builder
                    .build_bit_cast(pv.into_float_value(), i64t, "b")
                    .map_err(err)?;
                args.push(b.into());
            }
            LirType::F32(_) => {
                let w = builder
                    .build_bit_cast(pv.into_float_value(), context.i32_type(), "b")
                    .map_err(err)?
                    .into_int_value();
                let b = builder.build_int_z_extend(w, i64t, "b").map_err(err)?;
                args.push(b.into());
            }
            LirType::Bool => {
                let w = builder
                    .build_int_z_extend(pv.into_int_value(), i64t, "w")
                    .map_err(err)?;
                args.push(w.into());
            }
            LirType::Str => {
                let site = builder
                    .build_call(from_cstr, &[pv.into()], "")
                    .map_err(err)?;
                let ptr = match site.try_as_basic_value() {
                    ValueKind::Basic(v) => v.into_pointer_value(),
                    ValueKind::Instruction(_) => {
                        return Err(Diagnostic::new(
                            Code::E108,
                            "llvm subset: string convert returned void",
                        ));
                    }
                };
                let n = builder.build_ptr_to_int(ptr, i64t, "s").map_err(err)?;
                args.push(n.into());
                strings.push(ptr);
            }
            LirType::Pointer(inner) if matches!(inner.as_ref(), LirType::I8) => {
                let addr = builder
                    .build_ptr_to_int(pv.into_pointer_value(), i64t, "p")
                    .map_err(err)?;
                args.push(addr.into());
            }
            _ => {
                return Err(Diagnostic::new(
                    Code::E108,
                    format!("pub fn `{short}` has non-C-ABI param"),
                ));
            }
        }
    }
    let buf = builder
        .build_alloca(i8t.array_type(512), "trap")
        .map_err(err)?;
    let slot = builder
        .build_bit_cast(buf, ptr_t, "slot")
        .map_err(err)?
        .into_pointer_value();
    let site = builder
        .build_call(setjmp_fn, &[slot.into()], "sj")
        .map_err(err)?;
    let jumped = match site.try_as_basic_value() {
        ValueKind::Basic(v) => v.into_int_value(),
        ValueKind::Instruction(_) => {
            return Err(Diagnostic::new(
                Code::E108,
                "llvm subset: setjmp returned void",
            ));
        }
    };
    let panicked = builder
        .build_int_compare(
            inkwell::IntPredicate::NE,
            jumped,
            context.i32_type().const_zero(),
            "panicked",
        )
        .map_err(err)?;
    builder
        .build_conditional_branch(panicked, panic_bb, run_bb)
        .map_err(err)?;
    builder.position_at_end(run_bb);
    builder
        .build_call(export_push, &[slot.into()], "")
        .map_err(err)?;
    let site = builder.build_call(internal, &args, "r").map_err(err)?;
    builder.build_call(export_pop, &[], "").map_err(err)?;
    let drained_i8 = match builder
        .build_call(export_drain, &[], "drained")
        .map_err(err)?
        .try_as_basic_value()
    {
        ValueKind::Basic(v) => v.into_int_value(),
        ValueKind::Instruction(_) => {
            return Err(Diagnostic::new(
                Code::E108,
                "llvm subset: drain returned void",
            ));
        }
    };
    let drained = builder
        .build_int_compare(
            inkwell::IntPredicate::NE,
            drained_i8,
            context.i8_type().const_zero(),
            "haserr",
        )
        .map_err(err)?;
    let ok_bb = context.append_basic_block(wrap, "ok");
    builder
        .build_conditional_branch(drained, panic_bb, ok_bb)
        .map_err(err)?;
    builder.position_at_end(ok_bb);
    for s in &strings {
        builder
            .build_call(release_str, &[(*s).into()], "")
            .map_err(err)?;
    }
    match ret {
        LirType::I64 | LirType::U64 | LirType::I8 => {
            let v = match site.try_as_basic_value() {
                ValueKind::Basic(v) => v.into_int_value(),
                ValueKind::Instruction(_) => {
                    return Err(Diagnostic::new(
                        Code::E108,
                        "llvm subset: call returned void",
                    ));
                }
            };
            builder.build_return(Some(&v)).map_err(err)?;
        }
        LirType::F64(_) => {
            let v = match site.try_as_basic_value() {
                ValueKind::Basic(v) => v.into_int_value(),
                ValueKind::Instruction(_) => {
                    return Err(Diagnostic::new(
                        Code::E108,
                        "llvm subset: call returned void",
                    ));
                }
            };
            let d = builder.build_bit_cast(v, f64t, "d").map_err(err)?;
            builder.build_return(Some(&d)).map_err(err)?;
        }
        LirType::F32(_) => {
            let v = match site.try_as_basic_value() {
                ValueKind::Basic(v) => v.into_int_value(),
                ValueKind::Instruction(_) => {
                    return Err(Diagnostic::new(
                        Code::E108,
                        "llvm subset: call returned void",
                    ));
                }
            };
            let w = builder
                .build_int_truncate(v, context.i32_type(), "w")
                .map_err(err)?;
            let d = builder.build_bit_cast(w, f32t, "d").map_err(err)?;
            builder.build_return(Some(&d)).map_err(err)?;
        }
        LirType::Bool => {
            let v = match site.try_as_basic_value() {
                ValueKind::Basic(v) => v.into_int_value(),
                ValueKind::Instruction(_) => {
                    return Err(Diagnostic::new(
                        Code::E108,
                        "llvm subset: call returned void",
                    ));
                }
            };
            let b = builder.build_int_truncate(v, i8t, "b").map_err(err)?;
            builder.build_return(Some(&b)).map_err(err)?;
        }
        _ => {
            builder.build_return(None).map_err(err)?;
        }
    }
    builder.position_at_end(panic_bb);
    for s in &strings {
        builder
            .build_call(release_str, &[(*s).into()], "")
            .map_err(err)?;
    }
    match ret {
        LirType::I64 | LirType::I8 => {
            let sentinel = i64t.const_int(i64::MIN as u64, false);
            builder.build_return(Some(&sentinel)).map_err(err)?;
        }
        LirType::F64(_) => {
            let nan = f64t.const_float(f64::NAN);
            builder.build_return(Some(&nan)).map_err(err)?;
        }
        LirType::F32(_) => {
            let nan = f32t.const_float(f64::NAN);
            builder.build_return(Some(&nan)).map_err(err)?;
        }
        LirType::Bool => {
            let no = i8t.const_zero();
            builder.build_return(Some(&no)).map_err(err)?;
        }
        _ => {
            builder.build_return(None).map_err(err)?;
        }
    }
    Ok(())
}

fn unroll_hint<'a>(cx: &'a FnCx<'a>, count: u32) -> inkwell::values::MetadataValue<'a> {
    use inkwell::values::BasicMetadataValueEnum as M;
    let i32t = cx.context.i32_type();
    cx.context.metadata_node(&[
        M::MetadataValue(cx.context.metadata_string("llvm.loop.unroll.count")),
        M::IntValue(i32t.const_int(count as u64, false)),
    ])
}

fn parallel_hint<'a>(
    cx: &'a FnCx<'a>,
    groups: &[inkwell::values::MetadataValue<'a>],
) -> inkwell::values::MetadataValue<'a> {
    use inkwell::values::BasicMetadataValueEnum as M;
    let mut ops: Vec<M> = Vec::with_capacity(groups.len() + 1);
    ops.push(M::MetadataValue(
        cx.context.metadata_string("llvm.loop.parallel_accesses"),
    ));
    for g in groups {
        ops.push(M::MetadataValue(*g));
    }
    cx.context.metadata_node(&ops)
}

fn trip_hint<'a>(cx: &'a FnCx<'a>, trip: u32) -> inkwell::values::MetadataValue<'a> {
    use inkwell::values::BasicMetadataValueEnum as M;
    let i32t = cx.context.i32_type();
    cx.context.metadata_node(&[
        M::MetadataValue(cx.context.metadata_string("llvm.loop.estimated_trip_count")),
        M::IntValue(i32t.const_int(trip as u64, false)),
    ])
}

const VEC_LANES_I64: u32 = 4;
const JAM_FACTOR: u32 = 2;
const MIN_VECTOR_TRIP: u32 = 16;

fn vectorize_hint<'a>(cx: &'a FnCx<'a>) -> inkwell::values::MetadataValue<'a> {
    use inkwell::values::BasicMetadataValueEnum as M;
    cx.context.metadata_node(&[
        M::MetadataValue(cx.context.metadata_string("llvm.loop.vectorize.enable")),
        M::IntValue(cx.context.bool_type().const_int(1, false)),
    ])
}

fn interleave_hint<'a>(cx: &'a FnCx<'a>, count: u32) -> inkwell::values::MetadataValue<'a> {
    use inkwell::values::BasicMetadataValueEnum as M;
    let i32t = cx.context.i32_type();
    cx.context.metadata_node(&[
        M::MetadataValue(cx.context.metadata_string("llvm.loop.interleave.count")),
        M::IntValue(i32t.const_int(count as u64, false)),
    ])
}

fn vector_shape(
    cx: &FnCx,
    f: &lir::instr::Function,
    loops: &[lir::licm::NaturalLoop],
    lp: &lir::licm::NaturalLoop,
    iv: Option<Local>,
    calls: bool,
    stride_facts: &Option<lir::bce::IndexStrideFacts>,
) -> (bool, bool) {
    let innermost = loops
        .iter()
        .all(|o| o.header == lp.header || !lp.blocks.contains(&o.header));
    let mut fresh_load = false;
    let mut fresh_store = false;
    let mut shape_ok = true;
    for bi in lp.blocks.iter() {
        for (ii, ins) in f.blocks[bi].instrs.iter().enumerate() {
            let stride_ok = |index: Local| match iv {
                Some(v) if v == index => true,
                Some(v) => match stride_facts {
                    Some(facts) => {
                        lir::bce::index_unit_stride_with_facts(f, facts, v, bi, ii, index)
                    }
                    None => lir::bce::index_unit_stride(f, v, bi, ii, index),
                },
                None => false,
            };
            match ins {
                Instr::ArrayGet {
                    arr,
                    elem_size,
                    index,
                    ..
                } => {
                    if array_inline_elem(cx, *arr, *elem_size).is_some()
                        && cx.fresh_array_root.contains_key(arr)
                    {
                        fresh_load = true;
                        if !stride_ok(*index) {
                            shape_ok = false;
                        }
                    } else {
                        shape_ok = false;
                    }
                }
                Instr::ArraySet {
                    arr,
                    elem_size,
                    index,
                    value,
                    ..
                } => {
                    let prim = matches!(
                        cx.ftypes.get(*value as usize),
                        Some(LirType::I64) | Some(LirType::I8) | Some(LirType::F64(_)) | Some(LirType::F32(_))
                    );
                    if prim
                        && array_inline_elem(cx, *arr, *elem_size).is_some()
                        && cx.fresh_array_root.contains_key(arr)
                    {
                        fresh_store = true;
                        if !stride_ok(*index) {
                            shape_ok = false;
                        }
                    } else {
                        shape_ok = false;
                    }
                }
                Instr::ArrayPush { .. } | Instr::ArrayPop { .. } => {
                    shape_ok = false;
                }
                _ => {}
            }
        }
    }
    (
        !calls && innermost && fresh_load && shape_ok,
        fresh_load && fresh_store,
    )
}

fn loop_id<'a>(
    cx: &'a FnCx<'a>,
    hints: &[inkwell::values::MetadataValue<'a>],
) -> inkwell::values::MetadataValue<'a> {
    unsafe {
        use inkwell::context::AsContextRef;
        use inkwell::values::AsValueRef;
        let ctx_ref = cx.context.as_ctx_ref();
        let mut parts: Vec<_> = hints
            .iter()
            .map(|h| llvm_sys::core::LLVMValueAsMetadata(h.as_value_ref()))
            .collect();
        let temp =
            llvm_sys::debuginfo::LLVMTemporaryMDNode(ctx_ref, parts.as_mut_ptr(), parts.len());
        let mut pair: Vec<_> = std::iter::once(temp).chain(parts.iter().copied()).collect();
        let node = llvm_sys::core::LLVMMDNodeInContext2(ctx_ref, pair.as_mut_ptr(), pair.len());
        llvm_sys::debuginfo::LLVMMetadataReplaceAllUsesWith(temp, node);
        let val = llvm_sys::core::LLVMMetadataAsValue(ctx_ref, node);
        inkwell::values::MetadataValue::new(val)
    }
}

fn tag_loop_facts(
    cx: &FnCx,
    f: &lir::instr::Function,
    loops: &[lir::licm::NaturalLoop],
    exact_loops: &[lir::bce::ExactCountLoop],
) -> Result<(), Diagnostic> {
    let exact_iv: BTreeMap<usize, Local> =
        exact_loops.iter().map(|t| (t.header, t.iv)).collect();
    let stride_facts = if exact_iv.is_empty() {
        None
    } else {
        Some(lir::bce::index_stride_facts(f))
    };
    let kind = cx.context.get_kind_id("llvm.loop");
    for lp in loops {
        let mut calls = false;
        for bi in lp.blocks.iter() {
            for ins in &f.blocks[bi].instrs {
                if matches!(ins, Instr::Call(_)) {
                    calls = true;
                    break;
                }
            }
            if calls {
                break;
            }
        }
        let mut hints: Vec<inkwell::values::MetadataValue> = Vec::new();
        let trip = cx
            .exact_trips
            .iter()
            .find(|(h, _, _)| *h == lp.header)
            .map(|(_, _, t)| *t);
        let has_exact_trip = trip.is_some();
        let (proven_inner, inline_pair) =
            vector_shape(cx, f, loops, lp, exact_iv.get(&lp.header).copied(), calls, &stride_facts);
        let vector_ok = proven_inner && matches!(trip, Some(t) if t >= MIN_VECTOR_TRIP);
        let unroll_blocked = vector_ok
            && inline_pair
            && matches!(trip, Some(t) if t % (VEC_LANES_I64 * JAM_FACTOR) != 0);
        if !calls && has_exact_trip && !unroll_blocked {
            hints.push(unroll_hint(cx, 4));
        }
        if vector_ok {
            hints.push(vectorize_hint(cx));
            hints.push(interleave_hint(cx, 2));
        }
        let mut has_fresh_load = false;
        for bi in lp.blocks.iter() {
            for ins in &f.blocks[bi].instrs {
                if let Instr::ArrayGet { arr, elem_size, .. } = ins {
                    if array_inline_elem(cx, *arr, *elem_size).is_some()
                        && cx.fresh_array_root.contains_key(arr)
                    {
                        has_fresh_load = true;
                    }
                }
            }
        }
        if has_fresh_load {
            if let Some(group) = cx.access_group {
                hints.push(parallel_hint(cx, &[group]));
            }
        }
        if let Some((_, _, trip)) = cx.exact_trips.iter().find(|(h, _, _)| *h == lp.header) {
            hints.push(trip_hint(cx, *trip));
        }
        if hints.is_empty() {
            continue;
        }
        let id = loop_id(cx, &hints);
        for bi in lp.blocks.iter() {
            let is_latch = match &f.blocks[bi].term {
                Terminator::Br(t) => *t == lp.header,
                Terminator::BrIf {
                    then_bb, else_bb, ..
                } => *then_bb == lp.header || *else_bb == lp.header,
                _ => false,
            };
            if !is_latch {
                continue;
            }
            if let Some(term) = cx.blocks[bi].get_terminator() {
                term.set_metadata(id, kind)
                    .map_err(|e| Diagnostic::new(Code::E108, format!("llvm build: {e}")))?;
            }
        }
    }
    Ok(())
}

fn emit_run_defers(cx: &mut FnCx, lir: &Module, keep: usize) -> Result<(), Diagnostic> {
    cx.cur_instr = usize::MAX;
    if cx.defers.is_empty() {
        return Ok(());
    }
    let base_slot = cx
        .defer_base
        .ok_or_else(|| Diagnostic::new(Code::E108, "llvm subset: defer without base"))?;
    let bodies = cx.defers.clone();
    let i64t = cx.context.i64_type();
    let func = cx
        .builder
        .get_insert_block()
        .and_then(|bb| bb.get_parent())
        .ok_or_else(|| Diagnostic::new(Code::E108, "llvm subset: defer outside block"))?;
    let head = cx.context.append_basic_block(func, "defer_head");
    let pop_bb = cx.context.append_basic_block(func, "defer_pop");
    let done = cx.context.append_basic_block(func, "defer_done");
    let resume_next = cx.context.append_basic_block(func, "defer_resume");
    let mut dispatch: Vec<inkwell::basic_block::BasicBlock> = Vec::with_capacity(bodies.len());
    let mut work: Vec<inkwell::basic_block::BasicBlock> = Vec::with_capacity(bodies.len());
    for (n, _) in bodies.iter().enumerate() {
        dispatch.push(
            cx.context
                .append_basic_block(func, &format!("defer_chk{n}")),
        );
        work.push(cx.context.append_basic_block(func, &format!("defer_do{n}")));
    }
    cx.builder.build_unconditional_branch(head).map_err(err)?;
    cx.builder.position_at_end(head);
    let site = cx.builder.build_call(cx.defer_len, &[], "").map_err(err)?;
    let len = match site.try_as_basic_value() {
        ValueKind::Basic(v) => v.into_int_value(),
        ValueKind::Instruction(_) => {
            return Err(Diagnostic::new(Code::E108, "llvm subset: defer len"));
        }
    };
    let base: inkwell::values::IntValue = cx
        .builder
        .build_load(i64t, base_slot, "defer_base")
        .map_err(err)?
        .into_int_value();
    let target = cx
        .builder
        .build_int_add(base, i64t.const_int(keep as u64, false), "defer_target")
        .map_err(err)?;
    let finished = cx
        .builder
        .build_int_compare(inkwell::IntPredicate::ULE, len, target, "defer_finished")
        .map_err(err)?;
    cx.builder
        .build_conditional_branch(finished, done, pop_bb)
        .map_err(err)?;
    cx.builder.position_at_end(pop_bb);
    let site = cx.builder.build_call(cx.defer_pop, &[], "").map_err(err)?;
    let id = match site.try_as_basic_value() {
        ValueKind::Basic(v) => v.into_int_value(),
        ValueKind::Instruction(_) => {
            return Err(Diagnostic::new(Code::E108, "llvm subset: defer pop"));
        }
    };
    cx.builder
        .build_unconditional_branch(dispatch[0])
        .map_err(err)?;
    for (n, body) in bodies.iter().enumerate() {
        cx.builder.position_at_end(dispatch[n]);
        let want = i64t.const_int(n as u64, false);
        let is_mine = cx
            .builder
            .build_int_compare(inkwell::IntPredicate::EQ, id, want, "defer_mine")
            .map_err(err)?;
        let next = if n + 1 < dispatch.len() {
            dispatch[n + 1]
        } else {
            done
        };
        cx.builder
            .build_conditional_branch(is_mine, work[n], next)
            .map_err(err)?;
        cx.builder.position_at_end(work[n]);
        for ins in body.iter() {
            lower_instr(cx, lir, ins, "defer")?;
        }
        cx.builder.build_unconditional_branch(head).map_err(err)?;
    }
    cx.builder.position_at_end(done);
    cx.builder
        .build_unconditional_branch(resume_next)
        .map_err(err)?;
    cx.builder.position_at_end(resume_next);
    Ok(())
}

fn err<E: std::fmt::Display>(e: E) -> Diagnostic {
    Diagnostic::new(Code::E108, format!("llvm build: {e}"))
}

fn load<'a>(cx: &FnCx<'a>, l: Local) -> Result<IntValue<'a>, Diagnostic> {
    let v = cx
        .builder
        .build_load(cx.context.i64_type(), cx.locals[l as usize], "v")
        .map_err(err)?
        .into_int_value();
    if let (Some(inst), Some(tag)) = (v.as_instruction(), cx.induction_ranges.get(&l)) {
        let _ = inst.set_metadata(*tag, cx.range_kind);
    }
    Ok(v)
}

fn load_value<'a>(cx: &FnCx<'a>, l: Local) -> Result<BasicValueEnum<'a>, Diagnostic> {
    match cx.ftypes.get(l as usize) {
        Some(LirType::Vec4f) | Some(LirType::Vec4i) => load_vec(cx, l).map(|v| v.into()),
        _ => load(cx, l).map(|v| v.into()),
    }
}

fn double_of<'a>(cx: &FnCx<'a>, l: Local) -> Result<FloatValue<'a>, Diagnostic> {
    float_of(cx, l, false)
}

fn float_of<'a>(cx: &FnCx<'a>, l: Local, to_f32: bool) -> Result<FloatValue<'a>, Diagnostic> {
    let bits = load(cx, l)?;
    let f64t = cx.context.f64_type();
    let f32t = cx.context.f32_type();
    match cx.ftypes.get(l as usize) {
        Some(LirType::F64(_)) => {
            let d = cx
                .builder
                .build_bit_cast(bits, f64t, "f")
                .map_err(err)?
                .into_float_value();
            if to_f32 {
                cx.builder.build_float_trunc(d, f32t, "f").map_err(err)
            } else {
                Ok(d)
            }
        }
        Some(LirType::F32(_)) => {
            let i32t = cx.context.i32_type();
            let w = cx
                .builder
                .build_int_truncate(bits, i32t, "w")
                .map_err(err)?;
            let f = cx
                .builder
                .build_bit_cast(w, f32t, "f")
                .map_err(err)?
                .into_float_value();
            if to_f32 {
                Ok(f)
            } else {
                cx.builder.build_float_ext(f, f64t, "f").map_err(err)
            }
        }
        _ => {
            if to_f32 {
                cx.builder.build_signed_int_to_float(bits, f32t, "f").map_err(err)
            } else {
                cx.builder.build_signed_int_to_float(bits, f64t, "f").map_err(err)
            }
        }
    }
}

fn store_float(cx: &mut FnCx, dst: Local, v: FloatValue) -> Result<(), Diagnostic> {
    let f64t = cx.context.f64_type();
    let f32t = cx.context.f32_type();
    let want_f32 = matches!(cx.ftypes.get(dst as usize), Some(LirType::F32(_)));
    let width = v.get_type().get_bit_width();
    let f = match (want_f32, width) {
        (true, 32) => v,
        (true, _) => cx
            .builder
            .build_float_trunc(v, f32t, "t")
            .map_err(err)?,
        (false, 64) => v,
        (false, _) => cx.builder.build_float_ext(v, f64t, "e").map_err(err)?,
    };
    let bits = if want_f32 {
        let w = cx
            .builder
            .build_bit_cast(f, cx.context.i32_type(), "b")
            .map_err(err)?
            .into_int_value();
        cx.builder
            .build_int_z_extend(w, cx.context.i64_type(), "b")
            .map_err(err)?
    } else {
        cx.builder
            .build_bit_cast(f, cx.context.i64_type(), "b")
            .map_err(err)?
            .into_int_value()
    };
    store(cx, dst, bits.into())
}

fn float_width_target(src: &LirType, dst: &LirType) -> Option<bool> {
    match (src, dst) {
        (LirType::F64(_), LirType::F32(_)) => Some(true),
        (LirType::F32(_), LirType::F64(_)) => Some(false),
        _ => None,
    }
}

fn float_slot_bits<'a>(
    cx: &FnCx<'a>,
    l: Local,
    to_f32: bool,
) -> Result<IntValue<'a>, Diagnostic> {
    let f = float_of(cx, l, to_f32)?;
    if to_f32 {
        let w = cx
            .builder
            .build_bit_cast(f, cx.context.i32_type(), "b")
            .map_err(err)?
            .into_int_value();
        cx.builder
            .build_int_z_extend(w, cx.context.i64_type(), "b")
            .map_err(err)
    } else {
        cx.builder
            .build_bit_cast(f, cx.context.i64_type(), "b")
            .map_err(err)
            .map(|v| v.into_int_value())
    }
}

fn convert_float_bits_value<'a>(
    cx: &FnCx<'a>,
    bits: IntValue<'a>,
    src_f32: bool,
    dst_f32: bool,
) -> Result<IntValue<'a>, Diagnostic> {
    if src_f32 && dst_f32 || !src_f32 && !dst_f32 {
        return Ok(bits);
    }
    if src_f32 {
        let w = cx
            .builder
            .build_int_truncate(bits, cx.context.i32_type(), "w")
            .map_err(err)?;
        let f = cx
            .builder
            .build_bit_cast(w, cx.context.f32_type(), "f")
            .map_err(err)?
            .into_float_value();
        let d = cx
            .builder
            .build_float_ext(f, cx.context.f64_type(), "f")
            .map_err(err)?;
        cx.builder
            .build_bit_cast(d, cx.context.i64_type(), "b")
            .map_err(err)
            .map(|v| v.into_int_value())
    } else {
        let d = cx
            .builder
            .build_bit_cast(bits, cx.context.f64_type(), "f")
            .map_err(err)?
            .into_float_value();
        let f = cx
            .builder
            .build_float_trunc(d, cx.context.f32_type(), "f")
            .map_err(err)?;
        let w = cx
            .builder
            .build_bit_cast(f, cx.context.i32_type(), "b")
            .map_err(err)?
            .into_int_value();
        cx.builder
            .build_int_z_extend(w, cx.context.i64_type(), "b")
            .map_err(err)
    }
}

fn dst_is_f32(cx: &FnCx, dst: Local, fallback: &[Local]) -> bool {
    match cx.ftypes.get(dst as usize) {
        Some(LirType::F32(_)) => true,
        Some(LirType::F64(_)) => false,
        _ => fallback
            .iter()
            .any(|l| matches!(cx.ftypes.get(*l as usize), Some(LirType::F32(_))))
            && !fallback
                .iter()
                .any(|l| matches!(cx.ftypes.get(*l as usize), Some(LirType::F64(_)))),
    }
}

fn fast_flags(_cx: &FnCx, v: FloatValue, fast: bool) -> Result<(), Diagnostic> {
    if !fast {
        return Ok(());
    }
    if let Some(inst) = v.as_instruction() {
        use inkwell::values::FastMathFlags;
        // The relaxed set spec 04_NUMERICS promises for FastFloat: nnan
        // ninf nsz arcp contract reassoc. ApproxFunc stays excluded (it
        // permits approximate transcendentals, forking backends). Two
        // caveats learned from post-O3 inspection: (1) arcp folds `x/C`
        // to `x*(1/C)` and reassoc rewrites fadd chains, both LLVM-only,
        // so exact-checksum FastFloat workloads must be canonicalized in
        // LIR first (Fma synthesis plus add-of-sub reassociation below);
        // backends then lower literally and agree bitwise. (2) Strict
        // `Float` never carries these flags, so strict prologues feeding
        // a FastFloat loop stay bit-identical everywhere.
        let all = FastMathFlags::AllowReassoc
            | FastMathFlags::NoNaNs
            | FastMathFlags::NoInfs
            | FastMathFlags::NoSignedZeros
            | FastMathFlags::AllowReciprocal
            | FastMathFlags::AllowContract;
        inst.set_fast_math_flags(all)
            .map_err(|e| Diagnostic::new(Code::E108, format!("llvm build: {e}")))?;
    }
    Ok(())
}

fn store_no_release(cx: &FnCx, dst: Local, v: BasicValueEnum) -> Result<(), Diagnostic> {
    cx.builder
        .build_store(cx.locals[dst as usize], v)
        .map_err(err)?;
    cx.writes
        .borrow_mut()
        .entry(dst)
        .or_default()
        .push((cx.cur_block, cx.cur_instr));
    Ok(())
}

fn store(cx: &mut FnCx, dst: Local, v: BasicValueEnum) -> Result<(), Diagnostic> {
    let heap_typed = matches!(
        cx.ftypes.get(dst as usize),
        Some(LirType::Obj(_))
            | Some(LirType::Str)
            | Some(LirType::Array(_))
            | Some(LirType::Enum(_))
            | Some(LirType::Any)
            | Some(LirType::Closure)
            | Some(LirType::Error)
    );
    let release_old = cx
        .release_old_ok
        .get(&(cx.cur_block, cx.cur_instr, dst))
        .copied()
        .unwrap_or(false);
    if heap_typed && (dst as usize) >= cx.nborrowed && !cx.stack.contains(&dst) && release_old {
        let keep = match v {
            BasicValueEnum::IntValue(iv) => Some(iv),
            _ => None,
        };
        release_any(cx, unsafe { &*cx.lir_ptr }, dst, keep, false)?;
    }
    store_no_release(cx, dst, v)
}

fn write_dominates(cx: &FnCx, dst: Local) -> bool {
    cx.writes.borrow().get(&dst).is_some_and(|writes| {
        writes
            .iter()
            .any(|&(b, i)| cx.dom.dominates(b, cx.cur_block) && (b != cx.cur_block || i < cx.cur_instr))
    })
}

fn obj_size(lir: &Module, cx: &FnCx, l: Local) -> Result<u64, Diagnostic> {
    match cx.ftypes.get(l as usize) {
        Some(LirType::Obj(name)) => match lir.class_index.get(&**name) {
            Some(ci) => Ok(instance_size(lir.classes[*ci].fields.len()) as u64),
            None => Err(Diagnostic::new(Code::E108, "release of unknown class")),
        },
        Some(LirType::Enum(ei)) => match lir.enums.get(*ei) {
            Some(d) => Ok(enum_instance_size(d) as u64),
            None => Err(Diagnostic::new(Code::E108, "release of unknown enum")),
        },
        _ => Err(Diagnostic::new(Code::E108, "release of non-object")),
    }
}

fn own(cx: &mut FnCx, l: Local) {
    if (l as usize) < cx.nborrowed {
        return;
    }
    cx.owned.insert(l);
    cx.ever_owned.insert(l);
}

fn any_retain_val(cx: &FnCx, v: inkwell::values::IntValue) -> Result<(), Diagnostic> {
    cx.builder
        .build_call(cx.any_retain, &[v.into()], "")
        .map_err(err)?;
    Ok(())
}

fn track_heap(
    cx: &FnCx,
    ptr: inkwell::values::IntValue,
    kind: u64,
    aux1: inkwell::values::IntValue,
    aux2: inkwell::values::IntValue,
) -> Result<(), Diagnostic> {
    let k = cx.context.i64_type().const_int(kind, false);
    cx.builder
        .build_call(
            cx.heap_track,
            &[ptr.into(), k.into(), aux1.into(), aux2.into()],
            "",
        )
        .map_err(err)?;
    Ok(())
}

// True when a local's static type is an object whose class metadata is
// missing: an erased type parameter (bare `T`/`U` in generic code). The
// slot still holds the uniform value representation, so ownership must go
// through the tag-dispatched any_retain/any_release pair, never the raw
// class retain/release (those abort on inline values and misread boxes).
fn erased_obj(lir: &Module, cx: &FnCx, l: Local) -> bool {
    match cx.ftypes.get(l as usize) {
        Some(LirType::Obj(name)) => !lir.class_index.contains_key(&**name),
        _ => false,
    }
}

fn rc_cell<'a>(
    cx: &FnCx<'a>,
    ptr: inkwell::values::PointerValue<'a>,
) -> Result<inkwell::values::PointerValue<'a>, Diagnostic> {
    cx.builder
        .build_pointer_cast(
            ptr,
            cx.context.ptr_type(inkwell::AddressSpace::default()),
            "rccell",
        )
        .map_err(err)
}

fn rc_load_relaxed<'a>(
    cx: &FnCx<'a>,
    cell: inkwell::values::PointerValue<'a>,
) -> Result<inkwell::values::IntValue<'a>, Diagnostic> {
    rc_load(cx, cell, true)
}

fn rc_load<'a>(
    cx: &FnCx<'a>,
    cell: inkwell::values::PointerValue<'a>,
    atomic: bool,
) -> Result<inkwell::values::IntValue<'a>, Diagnostic> {
    let loaded = cx
        .builder
        .build_load(cx.context.i32_type(), cell, "rccount")
        .map_err(err)?
        .into_int_value();
    if atomic {
    if let Some(inst) = cx
        .builder
        .get_insert_block()
        .and_then(|b| b.get_last_instruction())
    {
        inst.set_atomic_ordering(inkwell::AtomicOrdering::Monotonic)
            .map_err(|_| {
                Diagnostic::new(Code::E108, "llvm subset: cannot mark refcount load atomic")
            })?;
    }
    }
    Ok(loaded)
}

fn emit_retain(
    cx: &FnCx,
    ptr: inkwell::values::PointerValue,
    local: bool,
) -> Result<(), Diagnostic> {
    let fv = cx
        .builder
        .get_insert_block()
        .and_then(|b| b.get_parent())
        .ok_or_else(|| Diagnostic::new(Code::E108, "llvm subset: no insert function"))?;
    let is_null = cx
        .builder
        .build_ptr_to_int(
            ptr,
            cx.context.i64_type(),
            "rcptr",
        )
        .map_err(err)?;
    let zero64 = cx.context.i64_type().const_zero();
    let is_null = cx
        .builder
        .build_int_compare(inkwell::IntPredicate::EQ, is_null, zero64, "rcnull")
        .map_err(err)?;
    let fast_bb = cx.context.append_basic_block(fv, "rc_fast");
    let check_bb = cx.context.append_basic_block(fv, "rc_check");
    let notimm_bb = cx.context.append_basic_block(fv, "rc_notimm");
    let call_bb = cx.context.append_basic_block(fv, "rc_call");
    let merge_bb = cx.context.append_basic_block(fv, "rc_merge");
    cx.builder
        .build_conditional_branch(is_null, merge_bb, check_bb)
        .map_err(err)?;
    let i32t = cx.context.i32_type();
    cx.builder.position_at_end(check_bb);
    let cell = rc_cell(cx, ptr)?;
    let count = rc_load(cx, cell, !local)?;
    let immortal = i32t.const_int(0xFFFF_FFFF, false);
    let is_immortal = cx
        .builder
        .build_int_compare(inkwell::IntPredicate::EQ, count, immortal, "rcimm")
        .map_err(err)?;
    cx.builder
        .build_conditional_branch(is_immortal, merge_bb, notimm_bb)
        .map_err(err)?;
    cx.builder.position_at_end(notimm_bb);
    let is_zero = cx
        .builder
        .build_int_compare(inkwell::IntPredicate::EQ, count, i32t.const_zero(), "rczero")
        .map_err(err)?;
    cx.builder
        .build_conditional_branch(is_zero, call_bb, fast_bb)
        .map_err(err)?;
    cx.builder.position_at_end(fast_bb);
    if local {
        let next = cx
            .builder
            .build_int_add(count, i32t.const_int(1, false), "rclocal")
            .map_err(err)?;
        cx.builder.build_store(cell, next).map_err(err)?;
    } else {
        cx.builder
            .build_atomicrmw(
                inkwell::AtomicRMWBinOp::Add,
                cell,
                i32t.const_int(1, false),
                inkwell::AtomicOrdering::Monotonic,
            )
            .map_err(err)?;
    }
    cx.builder.build_unconditional_branch(merge_bb).map_err(err)?;
    cx.builder.position_at_end(call_bb);
    cx.builder
        .build_call(cx.retain, &[ptr.into()], "")
        .map_err(err)?;
    cx.builder.build_unconditional_branch(merge_bb).map_err(err)?;
    cx.builder.position_at_end(merge_bb);
    Ok(())
}

fn emit_release_fast(
    cx: &FnCx,
    ptr: inkwell::values::PointerValue,
    slow: &dyn Fn(&FnCx) -> Result<(), Diagnostic>,
    local: bool,
) -> Result<(), Diagnostic> {
    let fv = cx
        .builder
        .get_insert_block()
        .and_then(|b| b.get_parent())
        .ok_or_else(|| Diagnostic::new(Code::E108, "llvm subset: no insert function"))?;
    let i32t = cx.context.i32_type();
    let is_null = cx
        .builder
        .build_ptr_to_int(ptr, cx.context.i64_type(), "relptr")
        .map_err(err)?;
    let is_null = cx
        .builder
        .build_int_compare(
            inkwell::IntPredicate::EQ,
            is_null,
            cx.context.i64_type().const_zero(),
            "relnull",
        )
        .map_err(err)?;
    let check_bb = cx.context.append_basic_block(fv, "rel_check");
    let dec_bb = cx.context.append_basic_block(fv, "rel_dec");
    let dec2_bb = cx.context.append_basic_block(fv, "rel_dec2");
    let destroy_bb = cx.context.append_basic_block(fv, "rel_destroy");
    let zero_bb = cx.context.append_basic_block(fv, "rel_zero");
    let merge_bb = cx.context.append_basic_block(fv, "rel_merge");
    cx.builder
        .build_conditional_branch(is_null, merge_bb, check_bb)
        .map_err(err)?;
    cx.builder.position_at_end(check_bb);
    let cell = rc_cell(cx, ptr)?;
    let count = rc_load(cx, cell, !local)?;
    let is_immortal = cx
        .builder
        .build_int_compare(
            inkwell::IntPredicate::EQ,
            count,
            i32t.const_int(0xFFFF_FFFF, false),
            "relimm",
        )
        .map_err(err)?;
    cx.builder
        .build_conditional_branch(is_immortal, merge_bb, dec_bb)
        .map_err(err)?;
    cx.builder.position_at_end(dec_bb);
    let prev = if local {
        let next = cx
            .builder
            .build_int_sub(count, i32t.const_int(1, false), "rellocal")
            .map_err(err)?;
        cx.builder.build_store(cell, next).map_err(err)?;
        count
    } else {
        cx.builder
            .build_atomicrmw(
                inkwell::AtomicRMWBinOp::Sub,
                cell,
                i32t.const_int(1, false),
                inkwell::AtomicOrdering::Release,
            )
            .map_err(err)?
    };
    let is_one = cx
        .builder
        .build_int_compare(inkwell::IntPredicate::EQ, prev, i32t.const_int(1, false), "relone")
        .map_err(err)?;
    cx.builder
        .build_conditional_branch(is_one, destroy_bb, dec2_bb)
        .map_err(err)?;
    cx.builder.position_at_end(dec2_bb);
    let is_zero = cx
        .builder
        .build_int_compare(inkwell::IntPredicate::EQ, prev, i32t.const_zero(), "relzero")
        .map_err(err)?;
    cx.builder
        .build_conditional_branch(is_zero, zero_bb, merge_bb)
        .map_err(err)?;
    for (bb, fence) in [(destroy_bb, true), (zero_bb, false)] {
        cx.builder.position_at_end(bb);
        if fence && !local {
            cx.builder
                .build_fence(inkwell::AtomicOrdering::Acquire, false, "")
                .map_err(err)?;
        }
        if local {
            cx.builder.build_store(cell, prev).map_err(err)?;
        } else {
            cx.builder
                .build_atomicrmw(
                    inkwell::AtomicRMWBinOp::Add,
                    cell,
                    i32t.const_int(1, false),
                    inkwell::AtomicOrdering::Monotonic,
                )
                .map_err(err)?;
        }
        slow(cx)?;
        cx.builder.build_unconditional_branch(merge_bb).map_err(err)?;
    }
    cx.builder.position_at_end(merge_bb);
    Ok(())
}

fn release_fast<'a>(
    cx: &FnCx<'a>,
    callee: inkwell::values::FunctionValue<'a>,
    ptr: inkwell::values::PointerValue<'a>,
    rest: &[inkwell::values::BasicMetadataValueEnum<'a>],
) -> Result<(), Diagnostic> {
    emit_release_fast(cx, ptr, &|cx| {
        let mut args: Vec<inkwell::values::BasicMetadataValueEnum<'a>> =
            Vec::with_capacity(rest.len() + 1);
        args.push(ptr.into());
        args.extend_from_slice(rest);
        cx.builder.build_call(callee, &args, "").map_err(err)?;
        Ok(())
    }, false)
}

fn release_fast_local<'a>(
    cx: &FnCx<'a>,
    callee: inkwell::values::FunctionValue<'a>,
    ptr: inkwell::values::PointerValue<'a>,
    rest: &[inkwell::values::BasicMetadataValueEnum<'a>],
) -> Result<(), Diagnostic> {
    emit_release_fast(cx, ptr, &|cx| {
        let mut args: Vec<inkwell::values::BasicMetadataValueEnum<'a>> =
            Vec::with_capacity(rest.len() + 1);
        args.push(ptr.into());
        args.extend_from_slice(rest);
        cx.builder.build_call(callee, &args, "").map_err(err)?;
        Ok(())
    }, true)
}

fn retain_val(
    cx: &FnCx,
    lir: &Module,
    l: Local,
    v: inkwell::values::IntValue,
) -> Result<(), Diagnostic> {
    retain_word(cx, lir, l, v, false)
}

fn retain_word(
    cx: &FnCx,
    lir: &Module,
    l: Local,
    raw: inkwell::values::IntValue,
    local: bool,
) -> Result<(), Diagnostic> {
    if matches!(cx.ftypes.get(l as usize), Some(LirType::Any)) || erased_obj(lir, cx, l) {
        any_retain_val(cx, raw)
    } else {
        let ptr = as_ptr(cx, raw)?;
        emit_retain(cx, ptr, local)
    }
}

fn any_release_val(cx: &FnCx, v: inkwell::values::IntValue) -> Result<(), Diagnostic> {
    cx.builder
        .build_call(cx.any_release, &[v.into()], "")
        .map_err(err)?;
    Ok(())
}

fn release_call_args(
    cx: &mut FnCx,
    lir: &Module,
    callee: Option<usize>,
    args: &[Local],
    dsts: &[Local],
    err: Option<Local>,
) -> Result<(), Diagnostic> {
    if let Some(id) = callee {
        if lir::temp_sweep::callee_may_consume(lir, id) {
            return Ok(());
        }
    } else {
        return Ok(());
    }
    for a in args.iter() {
        if !matches!(cx.ftypes.get(*a as usize), Some(LirType::Any)) {
            continue;
        }
        if dsts.contains(a) || err == Some(*a) {
            continue;
        }
        let v = load(cx, *a)?;
        any_release_val(cx, v)?;
    }
    Ok(())
}

fn as_ptr<'a>(
    cx: &FnCx<'a>,
    v: IntValue<'a>,
) -> Result<inkwell::values::PointerValue<'a>, Diagnostic> {
    cx.builder
        .build_int_to_ptr(v, cx.context.ptr_type(inkwell::AddressSpace::default()), "")
        .map_err(err)
}

fn local_alloca_ty<'a>(context: &'a Context, t: &LirType) -> BasicTypeEnum<'a> {
    match t {
        LirType::Vec4f => context.f32_type().vec_type(4).into(),
        LirType::Vec4i => context.i32_type().vec_type(4).into(),
        _ => context.i64_type().into(),
    }
}

fn load_vec<'a>(cx: &FnCx<'a>, l: Local) -> Result<VectorValue<'a>, Diagnostic> {
    let ty = match cx.ftypes.get(l as usize) {
        Some(LirType::Vec4f) => cx.context.f32_type().vec_type(4),
        Some(LirType::Vec4i) => cx.context.i32_type().vec_type(4),
        _ => {
            return Err(Diagnostic::new(
                Code::E108,
                "llvm subset: vector load of scalar",
            ));
        }
    };
    cx.builder
        .build_load(ty, cx.locals[l as usize], "v")
        .map_err(err)
        .map(|v| v.into_vector_value())
}

fn f32_of_lane<'a>(cx: &FnCx<'a>, l: Local) -> Result<FloatValue<'a>, Diagnostic> {
    let d = double_of(cx, l)?;
    cx.builder
        .build_float_trunc(d, cx.context.f32_type(), "t")
        .map_err(err)
}

fn store_f32(cx: &mut FnCx, dst: Local, v: FloatValue) -> Result<(), Diagnostic> {
    store_float(cx, dst, v)
}

fn i32_of_lane<'a>(cx: &FnCx<'a>, l: Local) -> Result<IntValue<'a>, Diagnostic> {
    let v = load(cx, l)?;
    cx.builder
        .build_int_truncate(v, cx.context.i32_type(), "t")
        .map_err(err)
}

fn store_i32(cx: &mut FnCx, dst: Local, v: IntValue) -> Result<(), Diagnostic> {
    let w = cx
        .builder
        .build_int_s_extend(v, cx.context.i64_type(), "e")
        .map_err(err)?;
    store(cx, dst, w.into())
}

fn str_addr<'a>(cx: &FnCx<'a>, text: &str) -> Result<IntValue<'a>, Diagnostic> {
    let gv = cx
        .strings
        .get(text)
        .copied()
        .ok_or_else(|| Diagnostic::new(Code::E108, "llvm subset: missing static str"))?;
    cx.builder
        .build_ptr_to_int(gv.as_pointer_value(), cx.context.i64_type(), "")
        .map_err(err)
}

fn release_str_val(cx: &FnCx, v: IntValue) -> Result<(), Diagnostic> {
    let ptr = as_ptr(cx, v)?;
    release_fast(cx, cx.release_str, ptr, &[])
}

fn guard_int<'a>(
    cx: &FnCx<'a>,
    ptr: IntValue<'a>,
    keep: Option<IntValue<'a>>,
) -> Result<IntValue<'a>, Diagnostic> {
    match keep {
        None => Ok(ptr),
        Some(k) => {
            let same = cx
                .builder
                .build_int_compare(IntPredicate::EQ, ptr, k, "alias")
                .map_err(err)?;
            let zero = cx.context.i64_type().const_zero();
            cx.builder
                .build_select(same, zero, ptr, "unguarded")
                .map_err(err)
                .map(|v| v.into_int_value())
        }
    }
}

fn release_any(
    cx: &mut FnCx,
    lir: &Module,
    l: Local,
    keep: Option<IntValue>,
    local: bool,
) -> Result<(), Diagnostic> {
    if cx.any_str.contains(&l) {
        let base = load(cx, l)?;
        release_str_val(cx, guard_int(cx, base, keep)?)?;
        cx.owned.remove(&l);
        return Ok(());
    }
    match cx.ftypes.get(l as usize).cloned() {
        Some(LirType::Closure) => {
            let base = load(cx, l)?;
            let raw = guard_int(cx, base, keep)?;
            let ptr = as_ptr(cx, raw)?;
            release_fast(cx, cx.closure_release, ptr, &[])?;
            cx.owned.remove(&l);
            Ok(())
        }
        Some(LirType::Str) => {
            let base = load(cx, l)?;
            release_str_val(cx, guard_int(cx, base, keep)?)?;
            cx.owned.remove(&l);
            Ok(())
        }
        Some(LirType::Error) => {
            let base = load(cx, l)?;
            let guarded = guard_int(cx, base, keep)?;
            cx.builder
                .build_call(cx.error_release, &[guarded.into()], "")
                .map_err(err)?;
            cx.owned.remove(&l);
            Ok(())
        }
        Some(LirType::Any) => {
            let base = load(cx, l)?;
            any_release_val(cx, guard_int(cx, base, keep)?)?;
            cx.owned.remove(&l);
            Ok(())
        }
        Some(LirType::Array(inner)) => {
            let base = load(cx, l)?;
            release_array_val(cx, lir, guard_int(cx, base, keep)?, &inner)?;
            cx.owned.remove(&l);
            Ok(())
        }
        Some(LirType::Enum(ei)) => {
            let size = match lir.enums.get(ei) {
                Some(d) => enum_instance_size(d) as u64,
                None => return Err(Diagnostic::new(Code::E108, "llvm subset: unknown enum")),
            };
            let raw = load(cx, l)?;
            let ptr = as_ptr(cx, guard_int(cx, raw, keep)?)?;
            let n = cx.context.i64_type().const_int(size, false);
            let dtor = enum_dtor_ptr(cx, lir, ei)?;
            release_fast(cx, cx.release, ptr, &[n.into(), dtor.into()])?;
            cx.owned.remove(&l);
            Ok(())
        }
        Some(LirType::Obj(name)) if lir.class_index.get(&*name).is_none() => {
            // Erased type parameter (e.g. bare `T` in generic prelude code):
            // no class metadata exists, but the slot holds the uniform
            // value representation, so tag-dispatched release is exact for
            // boxed/inline values and a no-op leak for raw heap objects.
            // Must not error here: the interpreter frees these exactly.
            let base = load(cx, l)?;
            any_release_val(cx, guard_int(cx, base, keep)?)?;
            cx.owned.remove(&l);
            Ok(())
        }
        _ => emit_release(cx, lir, l, keep, local),
    }
}

fn llvm_array_capturable(inner: &LirType) -> bool {
    matches!(
        inner,
        LirType::I64
            | LirType::U64
            | LirType::Bool
            | LirType::F64(_)
            | LirType::F32(_)
            | LirType::Null
            | LirType::Str
            | LirType::Closure
            | LirType::Obj(_)
            | LirType::Enum(_)
            | LirType::Any
    )
}

fn wrap_wasm_dtor<'a>(
    cx: &FnCx<'a>,
    key: &str,
    fv: inkwell::values::PointerValue<'a>,
) -> inkwell::values::PointerValue<'a> {
    if sysroot::target::active_target_ref().arch != sysroot::target::Arch::Wasm32 {
        return fv;
    }
    match cx.dtor_adapters.get(key) {
        Some(adapter) => adapter.as_global_value().as_pointer_value(),
        None => fv,
    }
}

fn product_dtor_ptr<'a>(
    cx: &FnCx<'a>,
    lir: &Module,
    fid: usize,
    wrap: bool,
) -> Result<inkwell::values::PointerValue<'a>, Diagnostic> {
    let fname = &lir.functions[fid].name;
    let fv = cx.funcs.get(&**fname).copied().ok_or_else(|| {
        Diagnostic::new(
            Code::E108,
            format!("llvm subset: unknown array dtor `{fname}`"),
        )
    })?;
    let ptr = fv.as_global_value().as_pointer_value();
    if wrap {
        Ok(wrap_wasm_dtor(cx, fname, ptr))
    } else {
        Ok(ptr)
    }
}

fn array_elem_dtor<'a>(
    cx: &FnCx<'a>,
    lir: &Module,
    elem: &LirType,
) -> Result<inkwell::values::PointerValue<'a>, Diagnostic> {
    let ptr_t = cx.context.ptr_type(inkwell::AddressSpace::default());
    if let Some(fid) = lir.array_dtors.get(lir::instr::type_key(elem).as_str()) {
        return product_dtor_ptr(cx, lir, *fid, true);
    }
    match elem {
        LirType::Obj(name) => match lir.class_index.get(&**name) {
            Some(fci) => match lir.classes[*fci].dtor {
                Some(fid) => product_dtor_ptr(cx, lir, fid, true),
                None => Ok(ptr_t.const_null()),
            },
            None => Ok(ptr_t.const_null()),
        },
        LirType::Str => Ok(wrap_wasm_dtor(
            cx,
            "rnx_release_str",
            cx.release_str.as_global_value().as_pointer_value(),
        )),
        LirType::Closure => Ok(wrap_wasm_dtor(
            cx,
            "rnx_closure_release",
            cx.closure_release.as_global_value().as_pointer_value(),
        )),
        LirType::Enum(ei) => match lir.enums.get(*ei).and_then(|e| e.dtor) {
            Some(fid) => product_dtor_ptr(cx, lir, fid, true),
            None => Ok(ptr_t.const_null()),
        },
        // On wasm32 the substrate calls this slot as (i64) -> i64, so the
        // 64-bit release runs behind the uniform adapter instead of the
        // pointer-sized entry point. Other targets keep the direct entry.
        LirType::Any => {
            if sysroot::target::active_target_ref().arch == sysroot::target::Arch::Wasm32 {
                Ok(wrap_wasm_dtor(
                    cx,
                    "rnx_any_release",
                    cx.any_release.as_global_value().as_pointer_value(),
                ))
            } else {
                Ok(cx.any_release.as_global_value().as_pointer_value())
            }
        }
        LirType::Array(_) => {
            let key = lir::instr::type_key(elem);
            match lir.array_dtors.get(key.as_str()) {
                Some(fid) => product_dtor_ptr(cx, lir, *fid, true),
                None => Err(Diagnostic::new(
                    Code::E108,
                    "llvm subset: missing array dtor",
                )),
            }
        }
        _ => Ok(ptr_t.const_null()),
    }
}

fn release_array_val(
    cx: &FnCx,
    lir: &Module,
    base: IntValue,
    elem: &LirType,
) -> Result<(), Diagnostic> {
    let ptr = as_ptr(cx, base)?;
    let n = cx
        .context
        .i64_type()
        .const_int(lir::instr::elem_size(elem) as u64, false);
    let dtor = array_elem_dtor(cx, lir, elem)?;
    release_fast(cx, cx.release_array, ptr, &[n.into(), dtor.into()])
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ArrElem {
    I64,
    F64,
}

fn array_inline_elem(cx: &FnCx, arr: Local, elem_size: usize) -> Option<ArrElem> {
    if elem_size != 8 {
        return None;
    }
    match cx.ftypes.get(arr as usize) {
        Some(LirType::Array(inner)) => match **inner {
            LirType::I64 | LirType::U64 | LirType::I8 => Some(ArrElem::I64),
            LirType::F64(_) => Some(ArrElem::F64),
            _ => None,
        },
        _ => None,
    }
}

fn tag_last(cx: &FnCx, tag: inkwell::values::MetadataValue) {
    if let Some(inst) = cx
        .builder
        .get_insert_block()
        .and_then(|b| b.get_last_instruction())
    {
        let _ = inst.set_metadata(tag, cx.tbaa_kind);
    }
}

// Array headers and element buffers both come from rnx_alloc, which
// guarantees at least 8-byte alignment, and every header field and element
// sits at a multiple-of-8 offset, so 8-byte accesses here are 8-aligned.
fn align_last(cx: &FnCx) {
    if let Some(inst) = cx
        .builder
        .get_insert_block()
        .and_then(|b| b.get_last_instruction())
    {
        let _ = inst.set_alignment(8);
    }
}

fn tag_group(cx: &FnCx, arr: Local) {
    if !cx.fresh_array_root.contains_key(&arr) {
        return;
    }
    if let Some(tag) = cx.access_group {
        if let Some(inst) = cx
            .builder
            .get_insert_block()
            .and_then(|b| b.get_last_instruction())
        {
            let _ = inst.set_metadata(tag, cx.acc_kind);
        }
    }
}

fn array_len_value<'a>(cx: &'a FnCx<'a>, ap: PointerValue<'a>) -> Result<IntValue<'a>, Diagnostic> {
    let i8t = cx.context.i8_type();
    let i64t = cx.context.i64_type();
    let off = i64t.const_int(16, false);
    let field = unsafe { cx.builder.build_in_bounds_gep(i8t, ap, &[off], "") }.map_err(err)?;
    let loaded = cx.builder.build_load(i64t, field, "").map_err(err)?;
    align_last(cx);
    let v = loaded.into_int_value();
    tag_last(cx, cx.tbaa_header);
    Ok(v)
}

fn array_data_ptr<'a>(
    cx: &'a FnCx<'a>,
    ap: PointerValue<'a>,
) -> Result<PointerValue<'a>, Diagnostic> {
    let i8t = cx.context.i8_type();
    let i64t = cx.context.i64_type();
    let ptr_t = cx.context.ptr_type(inkwell::AddressSpace::default());
    let off = i64t.const_int(32, false);
    let field = unsafe { cx.builder.build_in_bounds_gep(i8t, ap, &[off], "") }.map_err(err)?;
    let loaded = cx.builder.build_load(ptr_t, field, "").map_err(err)?;
    align_last(cx);
    let data = loaded.into_pointer_value();
    tag_last(cx, cx.tbaa_header);
    Ok(data)
}

fn array_elem_ptr<'a>(
    cx: &'a FnCx<'a>,
    datap: PointerValue<'a>,
    idx: IntValue<'a>,
) -> Result<PointerValue<'a>, Diagnostic> {
    let i64t = cx.context.i64_type();
    unsafe { cx.builder.build_in_bounds_gep(i64t, datap, &[idx], "") }.map_err(err)
}

fn inline_array_len(
    cx: &mut FnCx,
    span: diagnostics::Span,
    arr: Local,
    dst: Local,
) -> Result<(), Diagnostic> {
    let i64t = cx.context.i64_type();
    let a = load(cx, arr)?;
    if !cx.nonnull.contains(&arr) {
        trap_if_null(cx, span, "len of null", a)?;
    }
    let ap = as_ptr(cx, a)?;
    let raw = array_len_value(cx, ap)?;
    if cx.nonnull.contains(&arr) {
        return store_no_release(cx, dst, raw.into());
    }
    let isnull = cx.builder.build_is_null(ap, "").map_err(err)?;
    let len = cx
        .builder
        .build_select(isnull, i64t.const_zero(), raw, "")
        .map_err(err)?;
    store_no_release(cx, dst, len)
}

fn trap_if_null(
    cx: &FnCx,
    span: diagnostics::Span,
    msg: &str,
    recv: IntValue,
) -> Result<(), Diagnostic> {
    let i64t = cx.context.i64_type();
    let zero = i64t.const_zero();
    let is_null = cx
        .builder
        .build_int_compare(IntPredicate::EQ, recv, zero, "nullrecv")
        .map_err(err)?;
    let fv = cx
        .builder
        .get_insert_block()
        .and_then(|b| b.get_parent())
        .ok_or_else(|| Diagnostic::new(Code::E108, "llvm subset: no insert function"))?;
    let trap_bb = cx.context.append_basic_block(fv, "null_recv");
    let cont_bb = cx.context.append_basic_block(fv, "recv_ok");
    cx.builder
        .build_conditional_branch(is_null, trap_bb, cont_bb)
        .map_err(err)?;
    cx.builder.position_at_end(trap_bb);
    let m = str_addr(cx, msg)?;
    let ptr_t = cx.context.ptr_type(inkwell::AddressSpace::default());
    let p = cx.builder.build_int_to_ptr(m, ptr_t, "").map_err(err)?;
    let s = i64t.const_int(span.start as u64, false);
    let e = i64t.const_int(span.end as u64, false);
    cx.builder
        .build_call(cx.fatal_span, &[p.into(), s.into(), e.into()], "")
        .map_err(err)?;
    if cx.ret_slots <= 1 {
        cx.builder.build_return(Some(&zero)).map_err(err)?;
    } else {
        let fields: Vec<inkwell::types::BasicTypeEnum> = (0..cx.ret_slots)
            .map(|_| cx.context.i64_type().into())
            .collect();
        let st = cx.context.struct_type(&fields, false);
        let mut agg = st.get_undef();
        for i in 0..cx.ret_slots {
            agg = cx
                .builder
                .build_insert_value(agg, zero, i as u32, "errz")
                .map_err(err)?
                .into_struct_value();
        }
        cx.builder.build_return(Some(&agg)).map_err(err)?;
    }
    cx.builder.position_at_end(cont_bb);
    Ok(())
}

fn inline_array_get<'x>(
    cx: &mut FnCx<'x>,
    lir: &Module,
    arr: Local,
    index: Local,
    dst: Local,
    elem: ArrElem,
    checked: bool,
) -> Result<(), Diagnostic> {
    let i64t = cx.context.i64_type();
    let a = load(cx, arr)?;
    let ap = as_ptr(cx, a)?;
    let i = load(cx, index)?;
    if !checked {
        let datap = array_data_ptr(cx, ap)?;
        let ep = array_elem_ptr(cx, datap, i)?;
        let fast_bits = match elem {
            ArrElem::I64 => {
                let loaded = cx.builder.build_load(i64t, ep, "").map_err(err)?;
                align_last(cx);
                tag_group(cx, arr);
                let v = loaded.into_int_value();
                tag_last(cx, cx.tbaa_payload);
                v
            }
            ArrElem::F64 => {
                let loaded = cx
                    .builder
                    .build_load(cx.context.f64_type(), ep, "")
                    .map_err(err)?;
                align_last(cx);
                tag_group(cx, arr);
                let d = loaded.into_float_value();
                tag_last(cx, cx.tbaa_payload);
                cx.builder
                    .build_bit_cast(d, i64t, "")
                    .map_err(err)?
                    .into_int_value()
            }
        };
        store_no_release(cx, dst, fast_bits.into())?;
        return Ok(());
    }
    let fv = cx
        .builder
        .get_insert_block()
        .and_then(|b| b.get_parent())
        .ok_or_else(|| Diagnostic::new(Code::E108, "llvm subset: no insert function"))?;
    let slow_bb = cx.context.append_basic_block(fv, "ag_slow");
    let fast_bb = cx.context.append_basic_block(fv, "ag_fast");
    let join_bb = cx.context.append_basic_block(fv, "ag_join");
    if cx.nonnull.contains(&arr) {
        let len = array_len_value(cx, ap)?;
        let inrange = cx
            .builder
            .build_int_compare(IntPredicate::ULT, i, len, "")
            .map_err(err)?;
        let br = cx
            .builder
            .build_conditional_branch(inrange, fast_bb, slow_bb)
            .map_err(err)?;
        cold_branch(cx, br, 2000000, 1);
    } else {
        let check_bb = cx.context.append_basic_block(fv, "ag_check");
        let notnull = cx
            .builder
            .build_not(cx.builder.build_is_null(ap, "").map_err(err)?, "")
            .map_err(err)?;
        let br_null = cx
            .builder
            .build_conditional_branch(notnull, check_bb, slow_bb)
            .map_err(err)?;
        cold_branch(cx, br_null, 2000000, 1);
        cx.builder.position_at_end(check_bb);
        let len = array_len_value(cx, ap)?;
        let inrange = cx
            .builder
            .build_int_compare(IntPredicate::ULT, i, len, "")
            .map_err(err)?;
        let br = cx
            .builder
            .build_conditional_branch(inrange, fast_bb, slow_bb)
            .map_err(err)?;
        cold_branch(cx, br, 2000000, 1);
    }
    cx.builder.position_at_end(slow_bb);
    let e = i64t.const_int(8, false);
    let site = cx
        .builder
        .build_call(cx.array_get, &[ap.into(), i.into(), e.into()], "")
        .map_err(err)?;
    let slow_bits = match site.try_as_basic_value() {
        ValueKind::Basic(v) => v.into_int_value(),
        ValueKind::Instruction(_) => {
            return Err(Diagnostic::new(
                Code::E108,
                "llvm subset: array_get returned void",
            ));
        }
    };
    cx.builder
        .build_unconditional_branch(join_bb)
        .map_err(err)?;
    cx.builder.position_at_end(fast_bb);
    let datap = array_data_ptr(cx, ap)?;
    let ep = array_elem_ptr(cx, datap, i)?;
    let fast_bits = match elem {
        ArrElem::I64 => {
            let loaded = cx.builder.build_load(i64t, ep, "").map_err(err)?;
            align_last(cx);
            tag_group(cx, arr);
            let v = loaded.into_int_value();
            tag_last(cx, cx.tbaa_payload);
            v
        }
        ArrElem::F64 => {
            let loaded = cx
                .builder
                .build_load(cx.context.f64_type(), ep, "")
                .map_err(err)?;
            align_last(cx);
            tag_group(cx, arr);
            let d = loaded.into_float_value();
            tag_last(cx, cx.tbaa_payload);
            cx.builder
                .build_bit_cast(d, i64t, "")
                .map_err(err)?
                .into_int_value()
        }
    };
    cx.builder
        .build_unconditional_branch(join_bb)
        .map_err(err)?;
    cx.builder.position_at_end(join_bb);
    let phi = cx.builder.build_phi(i64t, "ag").map_err(err)?;
    phi.add_incoming(&[
        (&slow_bits as &dyn inkwell::values::BasicValue, slow_bb),
        (&fast_bits as &dyn inkwell::values::BasicValue, fast_bb),
    ]);
    let bits = phi.as_basic_value().into_int_value();
    store(cx, dst, bits.into())?;
    if matches!(
        cx.ftypes.get(dst as usize),
        Some(LirType::Obj(_) | LirType::Str | LirType::Array(_) | LirType::Enum(_))
    ) {
        retain_val(cx, lir, dst, bits)?;
        own(cx, dst);
    }
    Ok(())
}

fn inline_array_set(
    cx: &FnCx,
    arr: Local,
    index: Local,
    value: Local,
    checked: bool,
) -> Result<(), Diagnostic> {
    let i64t = cx.context.i64_type();
    let a = load(cx, arr)?;
    let ap = as_ptr(cx, a)?;
    let i = load(cx, index)?;
    let v = load(cx, value)?;
    if !checked {
        let datap = array_data_ptr(cx, ap)?;
        let ep = array_elem_ptr(cx, datap, i)?;
        cx.builder.build_store(ep, v).map_err(err)?;
        align_last(cx);
        tag_last(cx, cx.tbaa_payload);
        return Ok(());
    }
    let fv = cx
        .builder
        .get_insert_block()
        .and_then(|b| b.get_parent())
        .ok_or_else(|| Diagnostic::new(Code::E108, "llvm subset: no insert function"))?;
    let slow_bb = cx.context.append_basic_block(fv, "as_slow");
    let fast_bb = cx.context.append_basic_block(fv, "as_fast");
    let join_bb = cx.context.append_basic_block(fv, "as_join");
    if cx.nonnull.contains(&arr) {
        let len = array_len_value(cx, ap)?;
        let inrange = cx
            .builder
            .build_int_compare(IntPredicate::ULT, i, len, "")
            .map_err(err)?;
        let br = cx
            .builder
            .build_conditional_branch(inrange, fast_bb, slow_bb)
            .map_err(err)?;
        cold_branch(cx, br, 2000000, 1);
    } else {
        let check_bb = cx.context.append_basic_block(fv, "as_check");
        let notnull = cx
            .builder
            .build_not(cx.builder.build_is_null(ap, "").map_err(err)?, "")
            .map_err(err)?;
        let br_null = cx
            .builder
            .build_conditional_branch(notnull, check_bb, slow_bb)
            .map_err(err)?;
        cold_branch(cx, br_null, 2000000, 1);
        cx.builder.position_at_end(check_bb);
        let len = array_len_value(cx, ap)?;
        let inrange = cx
            .builder
            .build_int_compare(IntPredicate::ULT, i, len, "")
            .map_err(err)?;
        let br = cx
            .builder
            .build_conditional_branch(inrange, fast_bb, slow_bb)
            .map_err(err)?;
        cold_branch(cx, br, 2000000, 1);
    }
    cx.builder.position_at_end(slow_bb);
    let e = i64t.const_int(8, false);
    cx.builder
        .build_call(cx.array_set, &[ap.into(), i.into(), v.into(), e.into()], "")
        .map_err(err)?;
    cx.builder
        .build_unconditional_branch(join_bb)
        .map_err(err)?;
    cx.builder.position_at_end(fast_bb);
    let datap = array_data_ptr(cx, ap)?;
    let ep = array_elem_ptr(cx, datap, i)?;
    cx.builder.build_store(ep, v).map_err(err)?;
    align_last(cx);
    cx.builder
        .build_unconditional_branch(join_bb)
        .map_err(err)?;
    cx.builder.position_at_end(join_bb);
    Ok(())
}

fn array_len_slot<'a>(
    cx: &'a FnCx<'a>,
    ap: PointerValue<'a>,
) -> Result<PointerValue<'a>, Diagnostic> {
    let i8t = cx.context.i8_type();
    let i64t = cx.context.i64_type();
    let off = i64t.const_int(16, false);
    unsafe { cx.builder.build_in_bounds_gep(i8t, ap, &[off], "") }.map_err(err)
}

fn array_cap_value<'a>(cx: &'a FnCx<'a>, ap: PointerValue<'a>) -> Result<IntValue<'a>, Diagnostic> {
    let i8t = cx.context.i8_type();
    let i64t = cx.context.i64_type();
    let off = i64t.const_int(24, false);
    let field = unsafe { cx.builder.build_in_bounds_gep(i8t, ap, &[off], "") }.map_err(err)?;
    let loaded = cx.builder.build_load(i64t, field, "").map_err(err)?;
    align_last(cx);
    let v = loaded.into_int_value();
    tag_last(cx, cx.tbaa_header);
    Ok(v)
}

fn cold_branch(cx: &FnCx, br: inkwell::values::InstructionValue, then_w: u32, else_w: u32) {
    use inkwell::values::BasicMetadataValueEnum as M;
    let i32t = cx.context.i32_type();
    let node = cx.context.metadata_node(&[
        M::MetadataValue(cx.context.metadata_string("branch_weights")),
        M::IntValue(i32t.const_int(then_w as u64, false)),
        M::IntValue(i32t.const_int(else_w as u64, false)),
    ]);
    let _ = br.set_metadata(node, cx.context.get_kind_id("prof"));
}

fn inline_array_push(cx: &FnCx, arr: Local, value: Local) -> Result<(), Diagnostic> {
    let i64t = cx.context.i64_type();
    let a = load(cx, arr)?;
    let ap = as_ptr(cx, a)?;
    let v = load(cx, value)?;
    let fv = cx
        .builder
        .get_insert_block()
        .and_then(|b| b.get_parent())
        .ok_or_else(|| Diagnostic::new(Code::E108, "llvm subset: no insert function"))?;
    let slow_bb = cx.context.append_basic_block(fv, "ap_slow");
    let fast_bb = cx.context.append_basic_block(fv, "ap_fast");
    let join_bb = cx.context.append_basic_block(fv, "ap_join");
    let len = if cx.nonnull.contains(&arr) {
        let len = array_len_value(cx, ap)?;
        let cap = array_cap_value(cx, ap)?;
        let full = cx
            .builder
            .build_int_compare(IntPredicate::EQ, len, cap, "")
            .map_err(err)?;
        let br_full = cx
            .builder
            .build_conditional_branch(full, slow_bb, fast_bb)
            .map_err(err)?;
        cold_branch(cx, br_full, 1, 2000000);
        len
    } else {
        let check_bb = cx.context.append_basic_block(fv, "ap_check");
        let isnull = cx.builder.build_is_null(ap, "").map_err(err)?;
        let br_null = cx
            .builder
            .build_conditional_branch(isnull, slow_bb, check_bb)
            .map_err(err)?;
        cold_branch(cx, br_null, 1, 2000000);
        cx.builder.position_at_end(check_bb);
        let len = array_len_value(cx, ap)?;
        let cap = array_cap_value(cx, ap)?;
        let full = cx
            .builder
            .build_int_compare(IntPredicate::EQ, len, cap, "")
            .map_err(err)?;
        let br_full = cx
            .builder
            .build_conditional_branch(full, slow_bb, fast_bb)
            .map_err(err)?;
        cold_branch(cx, br_full, 1, 2000000);
        len
    };
    cx.builder.position_at_end(slow_bb);
    let e = i64t.const_int(8, false);
    cx.builder
        .build_call(cx.array_push, &[ap.into(), v.into(), e.into()], "")
        .map_err(err)?;
    cx.builder
        .build_unconditional_branch(join_bb)
        .map_err(err)?;
    cx.builder.position_at_end(fast_bb);
    let datap = array_data_ptr(cx, ap)?;
    let ep = array_elem_ptr(cx, datap, len)?;
    cx.builder.build_store(ep, v).map_err(err)?;
    align_last(cx);
    tag_last(cx, cx.tbaa_payload);
    let new_len = cx
        .builder
        .build_int_add(len, i64t.const_int(1, false), "")
        .map_err(err)?;
    let slot = array_len_slot(cx, ap)?;
    cx.builder.build_store(slot, new_len).map_err(err)?;
    align_last(cx);
    tag_last(cx, cx.tbaa_header);
    cx.builder
        .build_unconditional_branch(join_bb)
        .map_err(err)?;
    cx.builder.position_at_end(join_bb);
    Ok(())
}

fn try_sqrt_intrinsic<'a>(
    cx: &'a FnCx<'a>,
    arg: Local,
) -> Result<Option<IntValue<'a>>, Diagnostic> {
    if matches!(cx.ftypes.get(arg as usize), Some(LirType::F32(_))) {
        let decl = match cx.sqrt32_fn {
            Some(f) => f,
            None => return Ok(None),
        };
        let d = float_of(cx, arg, true)?;
        let site = cx.builder.build_call(decl, &[d.into()], "").map_err(err)?;
        return match site.try_as_basic_value() {
            ValueKind::Basic(v) => {
                let f = v.into_float_value();
                let w = cx
                    .builder
                    .build_bit_cast(f, cx.context.i32_type(), "")
                    .map_err(err)?
                    .into_int_value();
                let back = cx
                    .builder
                    .build_int_z_extend(w, cx.context.i64_type(), "")
                    .map_err(err)?;
                Ok(Some(back))
            }
            ValueKind::Instruction(_) => Ok(None),
        };
    }
    let decl = match cx.sqrt_fn {
        Some(f) => f,
        None => return Ok(None),
    };
    let f64t = cx.context.f64_type();
    let bits = load(cx, arg)?;
    let d = cx
        .builder
        .build_bit_cast(bits, f64t, "")
        .map_err(err)?
        .into_float_value();
    let site = cx.builder.build_call(decl, &[d.into()], "").map_err(err)?;
    match site.try_as_basic_value() {
        ValueKind::Basic(v) => {
            let f = v.into_float_value();
            let back = cx
                .builder
                .build_bit_cast(f, cx.context.i64_type(), "")
                .map_err(err)?
                .into_int_value();
            Ok(Some(back))
        }
        ValueKind::Instruction(_) => Ok(None),
    }
}

fn array_get_old<'a>(
    cx: &'a FnCx<'a>,
    arr: Local,
    index: Local,
    elem_size: usize,
    unchecked: bool,
) -> Result<IntValue<'a>, Diagnostic> {
    let a = load(cx, arr)?;
    let ap = as_ptr(cx, a)?;
    let i = load(cx, index)?;
    let e = cx.context.i64_type().const_int(elem_size as u64, false);
    let callee = if unchecked {
        cx.array_get_unchecked
    } else {
        cx.array_get
    };
    let site = cx
        .builder
        .build_call(callee, &[ap.into(), i.into(), e.into()], "")
        .map_err(err)?;
    match site.try_as_basic_value() {
        ValueKind::Basic(v) => Ok(v.into_int_value()),
        ValueKind::Instruction(_) => Err(Diagnostic::new(
            Code::E108,
            "llvm subset: array_get returned void",
        )),
    }
}

fn array_release_old(cx: &FnCx, lir: &Module, arr: Local, old: IntValue) -> Result<(), Diagnostic> {
    match cx.ftypes.get(arr as usize).cloned() {
        Some(LirType::Array(inner)) => match *inner {
            LirType::Str => release_str_val(cx, old),
            LirType::Enum(ei) => {
                let size = match lir.enums.get(ei) {
                    Some(d) => enum_instance_size(d) as u64,
                    None => return Err(Diagnostic::new(Code::E108, "llvm subset: unknown enum")),
                };
                let ptr = as_ptr(cx, old)?;
                let n = cx.context.i64_type().const_int(size, false);
                let dtor = enum_dtor_ptr(cx, lir, ei)?;
                release_fast(cx, cx.release, ptr, &[n.into(), dtor.into()])?;
                Ok(())
            }
            LirType::Obj(_) | LirType::Array(_) => {
                let ptr = as_ptr(cx, old)?;
                let n = cx
                    .context
                    .i64_type()
                    .const_int(lir::instr::elem_size(&inner) as u64, false);
                let dtor = array_elem_dtor(cx, lir, &inner)?;
                release_fast(cx, cx.release_array, ptr, &[n.into(), dtor.into()])?;
                Ok(())
            }
            LirType::Any => any_release_val(cx, old),
            _ => Ok(()),
        },
        _ => Ok(()),
    }
}

fn dtor_ptr<'a>(
    cx: &FnCx<'a>,
    lir: &Module,
    l: Local,
) -> Result<inkwell::values::PointerValue<'a>, Diagnostic> {
    let ptr_t = cx.context.ptr_type(inkwell::AddressSpace::default());
    let fid = match cx.ftypes.get(l as usize) {
        Some(LirType::Obj(name)) => {
            let ci = lir
                .class_index
                .get(&**name)
                .copied()
                .ok_or_else(|| Diagnostic::new(Code::E108, "llvm subset: unknown class"))?;
            lir.classes[ci].dtor
        }
        Some(LirType::Enum(ei)) => {
            lir.enums
                .get(*ei)
                .ok_or_else(|| Diagnostic::new(Code::E108, "llvm subset: unknown enum"))?
                .dtor
        }
        _ => {
            return Err(Diagnostic::new(
                Code::E108,
                "llvm subset: dtor of non-object",
            ));
        }
    };
    match fid {
        Some(fid) => {
            let fname = &lir.functions[fid].name;
            let fv = cx.funcs.get(&**fname).copied().ok_or_else(|| {
                Diagnostic::new(Code::E108, format!("llvm subset: unknown dtor `{fname}`"))
            })?;
            Ok(fv.as_global_value().as_pointer_value())
        }
        None => Ok(ptr_t.const_null()),
    }
}

fn enum_dtor_ptr<'a>(
    cx: &FnCx<'a>,
    lir: &Module,
    ei: usize,
) -> Result<inkwell::values::PointerValue<'a>, Diagnostic> {
    let ptr_t = cx.context.ptr_type(inkwell::AddressSpace::default());
    let dtor = lir.enums.get(ei).and_then(|e| e.dtor);
    match dtor {
        Some(fid) => {
            let fname = &lir.functions[fid].name;
            let fv = cx.funcs.get(&**fname).copied().ok_or_else(|| {
                Diagnostic::new(
                    Code::E108,
                    format!("llvm subset: unknown enum dtor `{fname}`"),
                )
            })?;
            Ok(fv.as_global_value().as_pointer_value())
        }
        None => Ok(ptr_t.const_null()),
    }
}

fn field_dtor_ptr<'a>(
    cx: &FnCx<'a>,
    lir: &Module,
    obj: Local,
    field: usize,
) -> Result<inkwell::values::PointerValue<'a>, Diagnostic> {
    let ptr_t = cx.context.ptr_type(inkwell::AddressSpace::default());
    let class_name = match cx.ftypes.get(obj as usize) {
        Some(LirType::Obj(name)) => name.clone(),
        _ => {
            return Err(Diagnostic::new(
                Code::E108,
                "llvm subset: field of non-object",
            ));
        }
    };
    let ci = lir
        .class_index
        .get(&*class_name)
        .copied()
        .ok_or_else(|| Diagnostic::new(Code::E108, "llvm subset: unknown class"))?;
    let fty = lir.classes[ci]
        .fields
        .get(field)
        .map(|f| f.ty.clone())
        .ok_or_else(|| Diagnostic::new(Code::E108, "llvm subset: field out of range"))?;
    let target = match fty {
        LirType::Obj(name) => name,
        _ => {
            return Err(Diagnostic::new(
                Code::E108,
                "llvm subset: release of non-object field",
            ));
        }
    };
    let fci = lir
        .class_index
        .get(&*target)
        .copied()
        .ok_or_else(|| Diagnostic::new(Code::E108, "llvm subset: unknown field class"))?;
    match lir.classes[fci].dtor {
        Some(fid) => {
            let fname = &lir.functions[fid].name;
            let fv = cx.funcs.get(&**fname).copied().ok_or_else(|| {
                Diagnostic::new(Code::E108, format!("llvm subset: unknown dtor `{fname}`"))
            })?;
            Ok(fv.as_global_value().as_pointer_value())
        }
        None => Ok(ptr_t.const_null()),
    }
}

fn emit_release(
    cx: &mut FnCx,
    lir: &Module,
    l: Local,
    keep: Option<IntValue>,
    local: bool,
) -> Result<(), Diagnostic> {
    let size = obj_size(lir, cx, l)?;
    let raw = load(cx, l)?;
    let ptr = as_ptr(cx, guard_int(cx, raw, keep)?)?;
    let n = cx.context.i64_type().const_int(size, false);
    let dtor = dtor_ptr(cx, lir, l)?;
    if local {
        release_fast_local(cx, cx.release, ptr, &[n.into(), dtor.into()])?;
    } else {
        release_fast(cx, cx.release, ptr, &[n.into(), dtor.into()])?;
    }
    cx.owned.remove(&l);
    Ok(())
}

fn byte_ptr<'a>(
    cx: &FnCx<'a>,
    base: IntValue<'a>,
    offset: usize,
) -> Result<inkwell::values::PointerValue<'a>, Diagnostic> {
    let i64t = cx.context.i64_type();
    let addr = cx
        .builder
        .build_int_add(base, i64t.const_int(offset as u64, false), "")
        .map_err(err)?;
    cx.builder
        .build_int_to_ptr(
            addr,
            cx.context.ptr_type(inkwell::AddressSpace::default()),
            "",
        )
        .map_err(err)
}

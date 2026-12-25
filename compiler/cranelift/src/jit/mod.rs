pub(super) use cranelift_codegen::control::ControlPlane;
pub(super) use cranelift_codegen::ir::{types, AbiParam, Function as ClFunction, InstBuilder, MemFlagsData, Signature, StackSlotData, StackSlotKind, UserFuncName};
pub(super) use cranelift_codegen::isa::CallConv;
pub(super) use cranelift_codegen::{settings, Context};
pub(super) use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
pub(super) use cranelift_jit::{ArenaMemoryProvider, JITBuilder, JITModule};
pub(super) use cranelift_module::{default_libcall_names, DataDescription, DataId, FuncId, Linkage, Module, ModuleReloc};
pub(super) use diagnostics::{Code, Diagnostic};
pub(super) use lir::instr::{Module as LirModule, Function as LirFunction, *};
pub(super) use std::collections::{BTreeMap, BTreeSet};
pub(super) use std::mem::ManuallyDrop;
pub(super) use std::sync::Arc;
pub(super) use std::sync::atomic::{AtomicU64, Ordering};

mod compile;
mod instr;

use self::compile::{check_supported, lower_fn};

use self::instr::FnLower;

// JIT calls go to extern "C" symbols in the host process, so signatures
// must use the host ABI. SystemV is only correct on System V targets:
// Windows x64/ARM use fastcall, and Apple ARM has its own tweaks.
pub(super) const fn host_call_conv() -> CallConv {
    if cfg!(windows) {
        CallConv::WindowsFastcall
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        CallConv::AppleAarch64
    } else {
        CallConv::SystemV
    }
}

pub type FunctionSlotId = u32;
pub type JitError = diagnostics::Diagnostic;

#[derive(Default)]
pub struct CodegenTimings {
    pub init: std::time::Duration,
    pub declare: std::time::Duration,
    pub define: std::time::Duration,
    pub clif_lower: std::time::Duration,
    pub clif_backend: std::time::Duration,
    pub finalize: std::time::Duration,
    pub fn_count: usize,
}

#[derive(Clone, Copy)]
pub struct HotCtx<'a> {
    pub sigs: &'a BTreeMap<FuncId, Signature>,
    pub slots: &'a BTreeMap<Arc<str>, FunctionSlotId>,
    pub table_base: usize,
}

struct RtIds {
    alloc: FuncId,
    release: FuncId,
    genref_create: FuncId,
    genref_get: FuncId,
    genref_get_borrowed: FuncId,
    genref_invalidate: FuncId,
    retain: FuncId,
    concat: FuncId,
    streq: FuncId,
    strcmp: FuncId,
    int_to_str: FuncId,
    uint_to_str: FuncId,
    float_to_str: FuncId,
    float32_to_bits: FuncId,
    float32_from_bits: FuncId,
    float32_to_str: FuncId,
    bool_to_str: FuncId,
    any_to_str: FuncId,
    eq_any_str: FuncId,
    eq_any: FuncId,
    release_str: FuncId,
    array_new: FuncId,
    array_push: FuncId,
    array_get: FuncId,
    array_set: FuncId,
    array_get_unchecked: FuncId,
    array_set_unchecked: FuncId,
    array_len: FuncId,
    release_array: FuncId,
    thread_spawn: FuncId,
    thread_join: FuncId,
    clock_mono: FuncId,
    clock_wall: FuncId,
    dev_tick: FuncId,
    crypto_random: FuncId,
    prng_seed: FuncId,
    prng_next: FuncId,
    file_open: FuncId,
    file_close: FuncId,
    file_read: FuncId,
    file_write: FuncId,
    file_flush: FuncId,
    file_seek: FuncId,
    file_tell: FuncId,
    file_from_handle: FuncId,
    io_is_tty: FuncId,
    io_winsize: FuncId,
    io_read_line: FuncId,
    io_set_raw: FuncId,
    path_exists: FuncId,
    path_remove: FuncId,
    test_assert: FuncId,
    test_check: FuncId,
    test_event: FuncId,
    env_count: FuncId,
    env_args_get: FuncId,
    env_get: FuncId,
    env_has: FuncId,
    env_set: FuncId,
    env_cwd: FuncId,
    host_version: FuncId,
    env_exit: FuncId,
    net_connect: FuncId,
    net_take_error: FuncId,
    net_connect_wait: FuncId,
    net_recv_wait: FuncId,
    net_send_wait: FuncId,
    net_recv_get: FuncId,
    net_send_buf: FuncId,
    net_recv_array: FuncId,
    net_error_text: FuncId,
    net_close: FuncId,
    net_listener_bind: FuncId,
    net_listener_bind_reuseport: FuncId,
    net_listener_port: FuncId,
    net_listener_accept_start: FuncId,
    net_listener_accept_wait: FuncId,
    net_listener_close: FuncId,
    tls_connect_start: FuncId,
    tls_handshake_start: FuncId,
    tls_handshake_wait: FuncId,
    tls_recv_wait: FuncId,
    tls_send_wait: FuncId,
    tls_recv_get: FuncId,
    tls_error_text: FuncId,
    tls_close: FuncId,
    tls_load: FuncId,
    tls_store: FuncId,
    proc_pid: FuncId,
    proc_remove_env: FuncId,
    proc_all_env_count: FuncId,
    proc_all_env_get: FuncId,
    proc_chdir: FuncId,
    proc_spawn: FuncId,
    proc_run: FuncId,
    proc_pid_of: FuncId,
    proc_write_stdin: FuncId,
    proc_read_stdout: FuncId,
    proc_read_stderr: FuncId,
    proc_close_stdin: FuncId,
    proc_wait: FuncId,
    proc_try_wait: FuncId,
    proc_kill: FuncId,
    proc_take_stdout: FuncId,
    proc_take_stderr: FuncId,
    proc_exit_code: FuncId,
    proc_forget: FuncId,
    os_platform: FuncId,
    os_arch: FuncId,
    os_hostname: FuncId,
    os_tmpdir: FuncId,
    os_homedir: FuncId,
    os_cpu_count: FuncId,
    os_uptime: FuncId,
    cpu_features: FuncId,
    cpu_has: FuncId,
    hw_register: FuncId,
    hw_register_code: FuncId,
    hw_enable: FuncId,
    hw_disable: FuncId,
    hw_enabled: FuncId,
    hw_end: FuncId,
    port_in: FuncId,
    port_out: FuncId,
    asm_wait: FuncId,
    asm_pause: FuncId,
    asm_barrier: FuncId,
    sysreg_read: FuncId,
    sysreg_write: FuncId,
    msr_read: FuncId,
    msr_write: FuncId,
    cpuid: FuncId,
    rdtsc: FuncId,
    cr3_read: FuncId,
    cr3_write: FuncId,
    invlpg: FuncId,
    dc_cvac: FuncId,
    ic_ivau: FuncId,
    asm_dsb: FuncId,
    asm_dmb: FuncId,
    asm_isb: FuncId,
    map_new: FuncId,
    map_set: FuncId,
    map_get: FuncId,
    map_has: FuncId,
    map_delete: FuncId,
    map_len: FuncId,
    map_clear: FuncId,
    map_keys: FuncId,
    map_values: FuncId,
    sync_atomic_get: FuncId,
    black_box: FuncId,
    sync_atomic_set: FuncId,
    sync_atomic_fetch_add: FuncId,
    sync_atomic_cas: FuncId,
    sync_channel_send: FuncId,
    sync_channel_send_str: FuncId,
    sync_channel_send_obj: FuncId,
    sync_channel_send_array: FuncId,
    sync_channel_recv: FuncId,
    sync_channel_try_recv: FuncId,
    sync_channel_len: FuncId,
    fs_pool_depth: FuncId,
    sync_channel_drop: FuncId,
    debug_live: FuncId,
    mutex_lock: FuncId,
    mutex_unlock: FuncId,
    mutex_try_lock: FuncId,
    rwlock_read_lock: FuncId,
    rwlock_read_unlock: FuncId,
    rwlock_write_lock: FuncId,
    rwlock_write_unlock: FuncId,
    rwlock_try_read_lock: FuncId,
    rwlock_try_write_lock: FuncId,
    condvar_wait: FuncId,
    condvar_wait_timeout: FuncId,
    condvar_notify_one: FuncId,
    condvar_notify_all: FuncId,
    barrier_wait: FuncId,
    pool_init: FuncId,
    pool_parallel_for: FuncId,
    pool_join: FuncId,
    pool_shutdown: FuncId,
    math_sqrt: FuncId,
    math_sin: FuncId,
    math_cos: FuncId,
    math_tan: FuncId,
    math_atan2: FuncId,
    math_pow: FuncId,
    math_floor: FuncId,
    math_ceil: FuncId,
    math_round: FuncId,
    math_log: FuncId,
    string_len: FuncId,
    string_trim: FuncId,
    string_concat: FuncId,
    string_split: FuncId,
    string_index_of: FuncId,
    string_index_of_from: FuncId,
    string_char_code_at: FuncId,
    string_from_char_code: FuncId,
    string_slice: FuncId,
    array_pop_fn: FuncId,
    any_box: FuncId,
    any_unbox: FuncId,
    any_unbox_heap: FuncId,
    any_retain: FuncId,
    any_release_box: FuncId,
    any_release: FuncId,
    heap_track: FuncId,
    closure_new: FuncId,
    closure_set: FuncId,
    closure_release: FuncId,
    fatal_span: FuncId,
    spawn_closure: FuncId,
    join_val: FuncId,
    join_err: FuncId,
    task_val: FuncId,
    task_err: FuncId,
    pool_new: FuncId,
    submit_handle: FuncId,
    submit_closure: FuncId,
    parallel_closure: FuncId,
    defer_push: FuncId,
    defer_pop: FuncId,
    defer_len: FuncId,
    any_tag: FuncId,
    obj_class: FuncId,
    error_set: FuncId,
    error_take: FuncId,
    error_class: FuncId,
    error_unbox: FuncId,
    error_str: FuncId,
    error_release: FuncId,
    note_type: FuncId,
    type_name: FuncId,
    typeof_any: FuncId,
    io_pretty: FuncId,
    note_array_kind: FuncId,
    note_fields: FuncId,
    note_enum: FuncId,
    array_slice: FuncId,
}

pub struct Jit {
    module: ManuallyDrop<JITModule>,
    funcs: BTreeMap<Arc<str>, FuncId>,
    sizes: BTreeMap<Arc<str>, usize>,
    vec_rets: BTreeSet<Arc<str>>,
    hot: bool,
    slots: BTreeMap<Arc<str>, FunctionSlotId>,
    slot_names: Vec<Arc<str>>,
    table: Option<Box<[AtomicU64]>>,
    versions: BTreeMap<Arc<str>, u64>,
    sigs: BTreeMap<FuncId, Signature>,
    rt: RtIds,
    bytes_fns: BTreeMap<String, FuncId>,
    statics: BTreeMap<String, DataId>,
    static_seq: usize,
    cells: Vec<DataId>,
    cell_seq: usize,
    foreign_ids: BTreeMap<(Arc<str>, Arc<str>), FuncId>,
    imports: BTreeMap<Arc<str>, usize>,
    epoch: u64,
    global_allocator: Option<(usize, usize)>,
    global_allocator_done: bool,
    panic_handler: Option<usize>,
    panic_handler_done: bool,
}

// Dropping a JITModule releases the memory its code lives in. Workers
// spawned from that code keep running after the entry function returns, so
// retiring the epoch first waits for them to leave. The module sits in
// ManuallyDrop because free_memory consumes it; without this, long-lived
// processes that re-JIT (hot-swap loops, multi-module test workers) leak one
// arena reservation plus all touched code pages per dropped module.
impl Drop for Jit {
    fn drop(&mut self) {
        runtime::native::rnx_jit_module_retire(self.epoch);
        let module = unsafe { ManuallyDrop::into_inner(std::ptr::read(&self.module)) };
        unsafe { module.free_memory() };
    }
}

fn fn_sig(f: &LirFunction) -> Signature {
    let mut sig = Signature::new(host_call_conv());
    for t in &*f.params {
        sig.params.push(AbiParam::new(match t {
            LirType::Vec4f => types::F32X4,
            LirType::Vec4i => types::I32X4,
            LirType::F32(_) => types::F32,
            _ => types::I64,
        }));
    }
    for t in lir::instr::flat_sig(&f.ret).iter().cloned() {
        sig.returns.push(AbiParam::new(match t {
            LirType::Vec4f => types::F32X4,
            LirType::Vec4i => types::I32X4,
            LirType::F32(_) => types::F32,
            _ => types::I64,
        }));
    }
    sig
}

fn foreign_sig(f: &ForeignFn) -> Signature {
    let mut sig = Signature::new(host_call_conv());
    for t in &*f.params {
        sig.params.push(AbiParam::new(match t {
            LirType::I8 | LirType::Bool => types::I8,
            LirType::F64(_) => types::F64,
            LirType::F32(_) => types::F32,
            _ => types::I64,
        }));
    }
    match &f.ret {
        LirType::Void => {}
        LirType::I8 | LirType::Bool => sig.returns.push(AbiParam::new(types::I8)),
        LirType::F64(_) => sig.returns.push(AbiParam::new(types::F64)),
        LirType::F32(_) => sig.returns.push(AbiParam::new(types::F32)),
        _ => sig.returns.push(AbiParam::new(types::I64)),
    }
    sig
}

fn sigs_equal(a: &Signature, b: &Signature) -> bool {
    if a.call_conv != b.call_conv || a.params.len() != b.params.len() || a.returns.len() != b.returns.len() {
        return false;
    }
    let param_eq = |x: &AbiParam, y: &AbiParam| {
        x.value_type == y.value_type && x.extension == y.extension && x.purpose == y.purpose
    };
    a.params.iter().zip(b.params.iter()).all(|(x, y)| param_eq(x, y))
        && a.returns.iter().zip(b.returns.iter()).all(|(x, y)| param_eq(x, y))
}

impl Jit {
    pub fn compile(lir: &LirModule) -> Result<Jit, Diagnostic> {
        Self::compile_inner(lir, false, 0)
    }

    pub fn compile_hot(lir: &LirModule) -> Result<Jit, Diagnostic> {
        Self::compile_inner(lir, true, 0)
    }

    pub fn compile_hot_reserve(lir: &LirModule, spare: usize) -> Result<Jit, Diagnostic> {
        Self::compile_inner(lir, true, spare)
    }

    fn compile_inner(lir: &LirModule, hot: bool, spare: usize) -> Result<Jit, Diagnostic> {
        Ok(Self::compile_inner_timed(lir, hot, spare)?.0)
    }

    pub fn compile_with_timings_jobs(lir: &LirModule, jobs: usize) -> Result<(Jit, CodegenTimings), Diagnostic> {
        Self::compile_inner_timed_jobs(lir, false, 0, jobs)
    }

    pub fn slot_of(&self, name: &str) -> Option<FunctionSlotId> {
        self.slots.get(name).copied()
    }

    pub fn intern_statics_for_reload(&mut self, lir: &LirModule) -> Result<(), JitError> {
        self.intern_statics(lir)?;
        self.intern_cells(lir)
    }

    pub fn hot_swap_function(&mut self, slot: FunctionSlotId, new_module: &LirModule) -> Result<(), JitError> {
        self.hot_swap_function_inner(slot, new_module, false)
    }

    pub fn hot_swap_function_preinterned(
        &mut self,
        slot: FunctionSlotId,
        new_module: &LirModule,
    ) -> Result<(), JitError> {
        self.hot_swap_function_inner(slot, new_module, true)
    }

    fn hot_swap_function_inner(
        &mut self,
        slot: FunctionSlotId,
        new_module: &LirModule,
        statics_preinterned: bool,
    ) -> Result<(), JitError> {
        if !self.hot {
            return Err(Diagnostic::new(Code::E108, "hot swap needs a hot JIT (compile_hot)"));
        }
        let name = self.slot_names.get(slot as usize).cloned().ok_or_else(|| {
            Diagnostic::new(Code::E108, format!("unknown dispatch slot {slot}"))
        })?;
        if !statics_preinterned {
            self.intern_statics(new_module)?;
            self.intern_cells(new_module)?;
        }
        let f_new = new_module.functions.iter().find(|f| &*f.name == &*name).ok_or_else(|| {
            Diagnostic::new(Code::E108, format!("hot swap: `{name}` missing from new module"))
        })?;
        check_supported(new_module, f_new)?;
        let orig_id = self.funcs.get(&*name).copied().ok_or_else(|| {
            Diagnostic::new(Code::E108, format!("hot swap: unknown function `{name}`"))
        })?;
        let new_sig = fn_sig(f_new);
        let orig_sig = self.sigs.get(&orig_id).ok_or_else(|| {
            Diagnostic::new(Code::E108, format!("hot swap: no signature for `{name}`"))
        })?;
        if !sigs_equal(&new_sig, orig_sig) {
            return Err(Diagnostic::new(
                Code::E108,
                format!("hot swap: signature change for `{name}` needs caller recompile"),
            ));
        }
        let ver = self.versions.get(&*name).copied().unwrap_or(0) + 1;
        let sym = format!("{name}#v{ver}");
        let new_id = self
            .module
            .declare_function(&sym, Linkage::Local, &new_sig)
            .map_err(|e| Diagnostic::new(Code::E108, format!("declare {sym}: {e}")))?;
        let mut codegen_ctx = self.module.make_context();
        codegen_ctx.func =
            ClFunction::with_name_signature(UserFuncName::user(0, new_id.as_u32()), new_sig);
        let table_base = self.table.as_ref().map(|t| t.as_ptr() as usize).unwrap_or(0);
        let hot_ctx = HotCtx { sigs: &self.sigs, slots: &self.slots, table_base };
        let mut ctx = FunctionBuilderContext::new();
        lower_fn(
            new_module,
            f_new,
            &self.funcs,
            &self.foreign_ids,
            &self.rt,
            Some(hot_ctx),
            &self.bytes_fns,
            &self.statics,
            &self.cells,
            &mut *self.module,
            &mut codegen_ctx.func,
            &mut ctx,
        )?;
        self.module
            .define_function(new_id, &mut codegen_ctx)
            .map_err(|e| Diagnostic::new(Code::E108, format!("define {sym}: {e}")))?;
        self.module
            .finalize_definitions()
            .map_err(|e| Diagnostic::new(Code::E108, format!("finalize {sym}: {e}")))?;
        let addr = self.module.get_finalized_function(new_id) as u64;
        runtime::native::rnx_jit_module_register(self.epoch, addr as usize, addr as usize);
        if let Some(t) = self.table.as_ref() {
            t[slot as usize].store(addr, Ordering::Release);
        }
        self.versions.insert(name.clone(), ver);
        let size = codegen_ctx
            .compiled_code()
            .map(|c| c.code_info().total_size as usize)
            .unwrap_or(0);
        self.sizes.insert(name, size);
        Ok(())
    }

    pub fn define_new_function(&mut self, name: &str, module: &LirModule) -> Result<FunctionSlotId, JitError> {
        if !self.hot {
            return Err(Diagnostic::new(Code::E108, "define needs a hot JIT (compile_hot)"));
        }
        if self.funcs.contains_key(name) {
            return Err(Diagnostic::new(Code::E108, format!("`{name}` already defined; use hot_swap_function")));
        }
        self.intern_statics(module)?;
        self.intern_cells(module)?;
        let f_new = module.functions.iter().find(|f| &*f.name == name).ok_or_else(|| {
            Diagnostic::new(Code::E108, format!("define: `{name}` missing from module"))
        })?;
        check_supported(module, f_new)?;
        let slot = self.slot_names.len();
        if slot >= self.table.as_ref().map(|t| t.len()).unwrap_or(0) {
            return Err(Diagnostic::new(Code::E108, "dispatch table full; restart the session"));
        }
        let new_sig = fn_sig(f_new);
        let new_id = self
            .module
            .declare_function(name, Linkage::Local, &new_sig)
            .map_err(|e| Diagnostic::new(Code::E108, format!("declare {name}: {e}")))?;
        let mut codegen_ctx = self.module.make_context();
        codegen_ctx.func =
            ClFunction::with_name_signature(UserFuncName::user(0, new_id.as_u32()), new_sig.clone());
        let table_base = self.table.as_ref().map(|t| t.as_ptr() as usize).unwrap_or(0);
        let mut ctx = FunctionBuilderContext::new();
        self.funcs.insert(f_new.name.clone(), new_id);
        self.sigs.insert(new_id, new_sig.clone());
        let hot_ctx = HotCtx { sigs: &self.sigs, slots: &self.slots, table_base };
        lower_fn(
            module,
            f_new,
            &self.funcs,
            &self.foreign_ids,
            &self.rt,
            Some(hot_ctx),
            &self.bytes_fns,
            &self.statics,
            &self.cells,
            &mut *self.module,
            &mut codegen_ctx.func,
            &mut ctx,
        )?;
        self.module
            .define_function(new_id, &mut codegen_ctx)
            .map_err(|e| Diagnostic::new(Code::E108, format!("define {name}: {e}")))?;
        self.module
            .finalize_definitions()
            .map_err(|e| Diagnostic::new(Code::E108, format!("finalize {name}: {e}")))?;
        let addr = self.module.get_finalized_function(new_id) as u64;
        runtime::native::rnx_jit_module_register(self.epoch, addr as usize, addr as usize);
        if let Some(t) = self.table.as_ref() {
            t[slot].store(addr, Ordering::Release);
        }
        self.slots.insert(f_new.name.clone(), slot as FunctionSlotId);
        self.slot_names.push(f_new.name.clone());
        let size = codegen_ctx
            .compiled_code()
            .map(|c| c.code_info().total_size as usize)
            .unwrap_or(0);
        self.sizes.insert(f_new.name.clone(), size);
        Ok(slot as FunctionSlotId)
    }

    pub fn perf_entries(&self) -> Vec<(Arc<str>, usize, usize)> {
        // `funcs` includes declared runtime imports with no compiled address.
        let mut out = Vec::with_capacity(self.sizes.len());
        for (name, size) in &self.sizes {
            let addr = if self.hot {
                self.slots
                    .get(&**name)
                    .and_then(|s| self.table.as_ref().map(|t| t[*s as usize].load(Ordering::Acquire) as usize))
                    .unwrap_or(0)
            } else {
                let id = self.funcs[&**name];
                self.module.get_finalized_function(id) as usize
            };
            out.push((Arc::clone(name), addr, *size));
        }
        out
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Resolve a function to its current entry address without holding a
    /// borrow on the Jit. Long-running dev sessions need this so an update
    /// can install new code while the old entry is still executing.
    pub fn entry_addr(&self, name: &str, arity: usize) -> Result<(*const u8, u64), Diagnostic> {
        if arity > 4 {
            return Err(Diagnostic::new(Code::E108, "jit arity > 4 pending"));
        }
        if self.vec_rets.contains(name) {
            return Err(Diagnostic::new(
                Code::E108,
                format!("jit entry `{name}` must return Int, not a vector"),
            ));
        }
        let id = self.funcs.get(name).copied().ok_or_else(|| {
            Diagnostic::new(Code::E108, format!("unknown function `{name}`"))
        })?;
        if self.sigs.get(&id).is_some_and(|sig| sig.returns.len() != 1) {
            return Err(Diagnostic::new(
                Code::E108,
                format!("jit entry `{name}` must return exactly one value"),
            ));
        }
        let ptr = if self.hot {
            let slot = self.slots.get(name).copied().ok_or_else(|| {
                Diagnostic::new(Code::E108, format!("unknown function `{name}`"))
            })?;
            let addr = self
                .table
                .as_ref()
                .ok_or_else(|| Diagnostic::new(Code::E108, "hot JIT has no dispatch table"))?[
                slot as usize
            ]
                .load(Ordering::Acquire);
            addr as *const u8
        } else if let Some(addr) = self.imports.get(name) {
            *addr as *const u8
        } else {
            self.module.get_finalized_function(id)
        };
        Ok((ptr, self.epoch))
    }

    /// Call a previously resolved entry address. The caller must have dropped
    /// any borrow on the Jit so a running dev session can install updates.
    pub unsafe fn invoke(addr: *const u8, epoch: u64, args: &[i64]) -> i64 {
        runtime::guard::guard_install();
        let _residency = runtime::native::JitResidency::enter(epoch);
        unsafe {
            match args.len() {
                0 => {
                    let f: unsafe extern "C" fn() -> i64 = std::mem::transmute(addr);
                    f()
                }
                1 => {
                    let f: unsafe extern "C" fn(i64) -> i64 = std::mem::transmute(addr);
                    f(args[0])
                }
                2 => {
                    let f: unsafe extern "C" fn(i64, i64) -> i64 = std::mem::transmute(addr);
                    f(args[0], args[1])
                }
                3 => {
                    let f: unsafe extern "C" fn(i64, i64, i64) -> i64 = std::mem::transmute(addr);
                    f(args[0], args[1], args[2])
                }
                _ => {
                    let f: unsafe extern "C" fn(i64, i64, i64, i64) -> i64 =
                        std::mem::transmute(addr);
                    f(args[0], args[1], args[2], args[3])
                }
            }
        }
    }

    pub fn ensure_registrations(&mut self) {
        if !self.panic_handler_done {
            self.panic_handler_done = true;
            if let Some(handler) = self.panic_handler {
                let set: unsafe extern "C" fn(Option<runtime::native::RnxPanicHandlerFn>) =
                    unsafe { std::mem::transmute(runtime::native::rnx_set_panic_handler as *const u8) };
                let handler_fn: runtime::native::RnxPanicHandlerFn = unsafe { std::mem::transmute(handler as *const u8) };
                unsafe { set(Some(handler_fn)) };
            }
        }
        if !self.global_allocator_done {
            self.global_allocator_done = true;
            if let Some((alloc, free)) = self.global_allocator {
                let set: unsafe extern "C" fn(Option<runtime::native::RnxAllocFn>, Option<runtime::native::RnxFreeFn>) =
                    unsafe { std::mem::transmute(runtime::native::rnx_set_allocator as *const u8) };
                let alloc_fn: runtime::native::RnxAllocFn = unsafe { std::mem::transmute(alloc as *const u8) };
                let free_fn: runtime::native::RnxFreeFn = unsafe { std::mem::transmute(free as *const u8) };
                unsafe { set(Some(alloc_fn), Some(free_fn)) };
            }
        }
    }

    pub fn call(&mut self, name: &str, args: &[i64]) -> Result<i64, Diagnostic> {
        runtime::guard::guard_install();
        // Holds this module's code mapped for the duration of the call, and
        // covers any worker this call detaches.
        let _residency = runtime::native::JitResidency::enter(self.epoch);
        let id = self.funcs.get(name).copied().ok_or_else(|| {
            Diagnostic::new(Code::E108, format!("unknown function `{name}`"))
        })?;
        if self.vec_rets.contains(name) {
            return Err(Diagnostic::new(
                Code::E108,
                format!("jit entry `{name}` must return Int, not a vector"),
            ));
        }
        let ptr = if self.hot {
            let slot = self.slots.get(name).copied().ok_or_else(|| {
                Diagnostic::new(Code::E108, format!("unknown function `{name}`"))
            })?;
            let addr = self
                .table
                .as_ref()
                .ok_or_else(|| Diagnostic::new(Code::E108, "hot JIT has no dispatch table"))?[
                slot as usize
            ]
                .load(Ordering::Acquire);
            addr as *const u8
        } else if let Some(addr) = self.imports.get(name) {
            *addr as *const u8
        } else {
            self.module.get_finalized_function(id)
        };
        if args.len() > 4 {
            return Err(Diagnostic::new(Code::E108, "jit arity > 4 pending"));
        }
        self.ensure_registrations();
        let v = unsafe {
            match args.len() {
                0 => {
                    let f: unsafe extern "C" fn() -> i64 = std::mem::transmute(ptr);
                    f()
                }
                1 => {
                    let f: unsafe extern "C" fn(i64) -> i64 = std::mem::transmute(ptr);
                    f(args[0])
                }
                2 => {
                    let f: unsafe extern "C" fn(i64, i64) -> i64 = std::mem::transmute(ptr);
                    f(args[0], args[1])
                }
                3 => {
                    let f: unsafe extern "C" fn(i64, i64, i64) -> i64 =
                        std::mem::transmute(ptr);
                    f(args[0], args[1], args[2])
                }
                _ => {
                    let f: unsafe extern "C" fn(i64, i64, i64, i64) -> i64 =
                        std::mem::transmute(ptr);
                    f(args[0], args[1], args[2], args[3])
                }
            }
        };
        if let Some((msg, start, end)) = runtime::native::take_fatal() {
            let span = diagnostics::Span { start, end };
            return Err(Diagnostic::new(Code::E108, format!("fatal: {msg}")).with_span(span));
        }
        if let Some(msg) = runtime::native::take_uncaught_message() {
            return Err(Diagnostic::new(Code::E108, format!("uncaught error: {msg}")));
        }
        Ok(v)
    }
}

fn obj_local(lir: &LirModule, f: &LirFunction, l: Local) -> Option<(usize, usize)> {
    match f.locals.get(l as usize) {
        Some(LirType::Obj(name)) => {
            let ci = *lir.class_index.get(&**name)?;
            Some((ci, l as usize))
        }
        _ => None,
    }
}

fn named_field(lir: &LirModule, f: &LirFunction, obj: Local, field: &str) -> Option<(usize, usize)> {
    let (ci, _) = obj_local(lir, f, obj)?;
    let fi = *lir.classes[ci].field_index.get(field)?;
    Some((ci, fi))
}

fn array_capturable(inner: &LirType) -> bool {
    matches!(
        inner,
        LirType::I64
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

pub fn native_flags() -> settings::Flags {
    settings::Flags::new(settings::builder())
}

pub(super) const SHARED_FLAGS: &[(&str, &str)] = &[
    (
        "enable_verifier",
        if cfg!(debug_assertions) { "true" } else { "false" },
    ),
    ("opt_level", "speed"),
    ("enable_nan_canonicalization", "false"),
    // Generated wrappers can return tuples wider than the available return
    // registers. Let Cranelift pass those through an implicit struct-return
    // pointer instead of rejecting the function.
    ("enable_multi_ret_implicit_sret", "true"),
];

#[derive(Debug, PartialEq, Eq)]
pub enum PrebuiltStatus {
    Used { symbols: usize },
    Fallback(&'static str),
}

const PREBUILT_FALLBACK: &str =
    "prebuilt stdlib missing or stale; stdlib JIT-compiles inline";

fn count_prebuilt_symbols(
    lir: &LirModule,
    loaded: &runtime::stdlib_cache::LoadedStdlib,
) -> usize {
    lir.functions
        .iter()
        .filter(|f| loaded.symbol(&f.name).is_some())
        .count()
}

pub fn prebuilt_stdlib_status_in(
    lir: &LirModule,
    cache_root: &std::path::Path,
) -> PrebuiltStatus {
    match runtime::stdlib_cache::open_cached_stdlib_in(cache_root) {
        None => PrebuiltStatus::Fallback(PREBUILT_FALLBACK),
        Some(loaded) => PrebuiltStatus::Used {
            symbols: count_prebuilt_symbols(lir, &loaded),
        },
    }
}

pub(super) fn register_loaded_prebuilt_stdlib(
    builder: &mut JITBuilder,
    lir: &LirModule,
    loaded: &runtime::stdlib_cache::LoadedStdlib,
) -> usize {
    let mut symbols = 0;
    for f in &lir.functions {
        if let Some(addr) = loaded.symbol(&f.name) {
            builder.symbol(&*f.name, addr);
            symbols += 1;
        }
    }
    symbols
}

fn prebuilt_import_eligible(f: &LirFunction) -> bool {
    if &*f.name == "Main" || &*f.name == "main" {
        return false;
    }
    if f.params
        .iter()
        .any(|t| matches!(t, LirType::Vec4f | LirType::Vec4i))
    {
        return false;
    }
    let rets = lir::instr::flat_sig(&f.ret);
    if rets.len() != 1 || matches!(rets[0], LirType::Vec4f | LirType::Vec4i) {
        return false;
    }
    let mut blocked = false;
    for block in &f.blocks {
        lir::instr::walk_instrs(&block.instrs, &mut |ins| {
            if matches!(
                ins,
                Instr::ObjNew { .. }
                    | Instr::ObjNewArena { .. }
                    | Instr::StackAlloc { .. }
                    | Instr::EnumNew { .. }
                    | Instr::ReleaseAs { .. }
                    | Instr::ClosureNew { .. }
                    | Instr::StaticLoad { .. }
                    | Instr::StaticStore { .. }
            ) {
                blocked = true;
            }
        });
    }
    !blocked
}

pub(super) fn prebuilt_import_names(
    lir: &LirModule,
    loaded: Option<&runtime::stdlib_cache::LoadedStdlib>,
) -> BTreeSet<Arc<str>> {
    let Some(loaded) = loaded else {
        return BTreeSet::new();
    };
    let mut names = BTreeSet::new();
    for f in &lir.functions {
        if prebuilt_import_eligible(f) && loaded.symbol(&f.name).is_some() {
            names.insert(f.name.clone());
        }
    }
    if names.iter().any(|name| loaded.symbol(name).is_none()) {
        return BTreeSet::new();
    }
    names
}

pub fn try_register_prebuilt_stdlib_in(
    builder: &mut JITBuilder,
    lir: &LirModule,
    cache_root: &std::path::Path,
) -> PrebuiltStatus {
    match runtime::stdlib_cache::open_cached_stdlib_in(cache_root) {
        None => PrebuiltStatus::Fallback(PREBUILT_FALLBACK),
        Some(loaded) => PrebuiltStatus::Used {
            symbols: register_loaded_prebuilt_stdlib(builder, lir, &loaded),
        },
    }
}

pub fn try_register_prebuilt_stdlib(builder: &mut JITBuilder, lir: &LirModule) -> PrebuiltStatus {
    try_register_prebuilt_stdlib_in(builder, lir, &frontend::cache::global_cache_dir())
}
#[cfg(test)]
mod abi_tests {
    use super::*;

    #[test]
    fn host_call_conv_matches_the_host_abi() {
        #[cfg(windows)]
        assert_eq!(host_call_conv(), CallConv::WindowsFastcall);
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        assert_eq!(host_call_conv(), CallConv::AppleAarch64);
        #[cfg(not(any(windows, all(target_os = "macos", target_arch = "aarch64"))))]
        assert_eq!(host_call_conv(), CallConv::SystemV);
    }
}

#[cfg(test)]
mod prebuilt_tests {
    use super::*;

    fn lowered(src: &str) -> LirModule {
        let mut module = frontend::modules::ModuleGraph::from_source(src).unwrap();
        assert!(frontend::desugar::desugar(&mut module).is_empty());
        lir::lower::lower(&module).unwrap()
    }

    fn scratch(name: &str) -> crate::scratch::Scratch {
        let dir = crate::scratch::dir(&format!("cl-{name}"));
        dir
    }

    fn cc_driver() -> Option<String> {
        ["cc", "gcc", "clang"].into_iter().find(|name| {
            std::env::var_os("PATH").map_or(false, |paths| {
                std::env::split_paths(&paths).any(|d| d.join(name).is_file())
            })
        }).map(|s| s.to_string())
    }

    #[test]
    fn missing_artifact_falls_back_to_inline() {
        let lir = lowered("fn Fib(n: Int): Int { if n < 2 { return n; } return Fib(n - 1) + Fib(n - 2); }");
        let root = scratch("missing");
        let mut builder = JITBuilder::with_flags(
            &[("enable_nan_canonicalization", "false")],
            default_libcall_names(),
        )
        .unwrap();
        assert_eq!(
            try_register_prebuilt_stdlib_in(&mut builder, &lir, &root),
            PrebuiltStatus::Fallback(PREBUILT_FALLBACK)
        );
        assert_eq!(
            prebuilt_stdlib_status_in(&lir, &root),
            PrebuiltStatus::Fallback(PREBUILT_FALLBACK)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn fresh_artifact_registers_symbols() {
        if !cfg!(target_os = "linux") {
            return;
        }
        let Some(driver) = cc_driver() else {
            return;
        };
        let lir = lowered("fn probe_fn(): Int { return 1; }");
        assert!(lir.functions.iter().any(|f| &*f.name == "probe_fn"));
        let root = scratch("fresh");
        let dir = runtime::stdlib_cache::artifact_dir_in(&root);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("probe.c");
        std::fs::write(&src, "int probe_fn(void) { return 1; }\n").unwrap();
        let out = dir.join(runtime::stdlib_cache::LIB_FILENAME);
        let status = std::process::Command::new(&driver)
            .args(["-shared", "-fPIC", "-o"])
            .arg(&out)
            .arg(&src)
            .status()
            .unwrap();
        assert!(status.success());
        runtime::stdlib_cache::mark_cached_in(&root).unwrap();
        assert_eq!(prebuilt_stdlib_status_in(&lir, &root), PrebuiltStatus::Used { symbols: 1 });
        let mut builder = JITBuilder::with_flags(
            &[("enable_nan_canonicalization", "false")],
            default_libcall_names(),
        )
        .unwrap();
        assert_eq!(
            try_register_prebuilt_stdlib_in(&mut builder, &lir, &root),
            PrebuiltStatus::Used { symbols: 1 }
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    fn build_probe_artifact(root: &std::path::Path, fresh: bool) {
        let dir = runtime::stdlib_cache::artifact_dir_in(root);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("probe.c");
        std::fs::write(
            &src,
            "int probe_fn(void) { return 7; }\nint Main(void) { return 1000; }\n",
        )
        .unwrap();
        let out = dir.join(runtime::stdlib_cache::LIB_FILENAME);
        let driver = cc_driver().unwrap();
        let status = std::process::Command::new(&driver)
            .args(["-shared", "-fPIC", "-o"])
            .arg(&out)
            .arg(&src)
            .status()
            .unwrap();
        assert!(status.success());
        if fresh {
            runtime::stdlib_cache::mark_cached_in(root).unwrap();
        } else {
            std::fs::write(dir.join(runtime::stdlib_cache::FINGERPRINT_FILENAME), "deadbeef\n")
                .unwrap();
        }
    }

    fn probe_lir() -> LirModule {
        lowered("fn probe_fn(): Int { return 99; } fn helper_fn(): Int { return 10; } fn Main(): Int { return probe_fn() + helper_fn(); }")
    }

    #[test]
    fn fresh_artifact_links_stdlib_functions_as_imports() {
        if !cfg!(target_os = "linux") {
            return;
        }
        if cc_driver().is_none() {
            return;
        }
        let lir = probe_lir();
        let root = scratch("impfresh");
        build_probe_artifact(&root, true);
        let (mut jit, _timings) =
            Jit::compile_inner_timed_jobs_in(&lir, false, 0, 1, &root).unwrap();
        assert_eq!(jit.call("Main", &[]).unwrap(), 17);
        assert_eq!(jit.call("probe_fn", &[]).unwrap(), 7);
        let entries = jit.perf_entries();
        assert!(entries.iter().any(|(name, _, _)| &**name == "Main"), "{entries:?}");
        assert!(
            entries.iter().any(|(name, _, _)| &**name == "helper_fn"),
            "{entries:?}"
        );
        assert!(
            !entries.iter().any(|(name, _, _)| &**name == "probe_fn"),
            "{entries:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn stale_artifact_keeps_stdlib_functions_local() {
        if !cfg!(target_os = "linux") {
            return;
        }
        if cc_driver().is_none() {
            return;
        }
        let lir = probe_lir();
        let root = scratch("impstale");
        build_probe_artifact(&root, false);
        let (mut jit, _timings) =
            Jit::compile_inner_timed_jobs_in(&lir, false, 0, 1, &root).unwrap();
        assert_eq!(jit.call("Main", &[]).unwrap(), 109);
        let entries = jit.perf_entries();
        assert!(
            entries.iter().any(|(name, _, _)| &**name == "probe_fn"),
            "{entries:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_artifact_keeps_stdlib_functions_local() {
        let lir = probe_lir();
        let root = scratch("impmissing");
        let (mut jit, _timings) =
            Jit::compile_inner_timed_jobs_in(&lir, false, 0, 1, &root).unwrap();
        assert_eq!(jit.call("Main", &[]).unwrap(), 109);
        let entries = jit.perf_entries();
        assert!(
            entries.iter().any(|(name, _, _)| &**name == "probe_fn"),
            "{entries:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn dev_pipeline_is_strict_subset_of_release() {
        assert!(runtime::lir_pipeline::dev_is_strict_subset_of_release());
        let dev = runtime::lir_pipeline::dev_passes();
        let release = runtime::lir_pipeline::release_passes();
        assert!(dev.iter().all(|p| release.contains(p)));
        assert!(dev.len() < release.len());
    }
}

#[cfg(test)]
mod perf_map_tests {
    use super::*;

    #[test]
    fn perf_entries_only_list_compiled_functions() {
        let src = "fn Fib(n: Int): Int { if n < 2 { return n; } return Fib(n - 1) + Fib(n - 2); } fn Main(): Int { return Fib(10); }";
        let mut module = frontend::modules::ModuleGraph::from_source(src).unwrap();
        assert!(frontend::desugar::desugar(&mut module).is_empty());
        let lir = lir::lower::lower(&module).unwrap();
        let names: BTreeSet<String> = lir.functions.iter().map(|f| f.name.to_string()).collect();
        let jit = Jit::compile(&lir).unwrap();
        let entries = jit.perf_entries();
        assert!(entries.iter().any(|(name, _, _)| &**name == "Main"));
        assert!(entries.iter().all(|(name, addr, _)| names.contains(&**name) && *addr != 0), "{entries:?}");
    }

    #[test]
    fn float32_arith_cmp_and_convert() {
        let src = "fn add32(a: Float32, b: Float32): Float32 { return a + b; } fn Main(): Int { let c: Float32 = add32(1.5, 2.25); let arr: Array<Float32> = []; arr.push(c); let e: Float32 = arr[0]; if e > 3.0 { let d: Float = e; if d > 3.5 { return 7; } return 1; } return 0; }";
        let mut module = frontend::modules::ModuleGraph::from_source(src).unwrap();
        assert!(frontend::desugar::desugar(&mut module).is_empty());
        let lir = lir::lower::lower(&module).unwrap();
        assert!(
            lir.functions.iter().any(|f| f.locals.iter().any(|t| matches!(t, LirType::F32(_)))),
            "expected an F32 local in lowered Main"
        );
        let mut jit = Jit::compile(&lir).unwrap();
        assert_eq!(jit.call("Main", &[]).unwrap(), 7);
    }
}

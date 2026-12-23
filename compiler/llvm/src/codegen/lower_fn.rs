use super::instr::{FnCx, lower_instr};
use super::*;

fn is_macho() -> bool {
    sysroot::target::active_target_ref().object == sysroot::target::ObjectFormat::MachO
}

fn text_section(name: &str) -> String {
    if is_macho() {
        "__TEXT,__text".to_string()
    } else {
        format!(".text.{name}")
    }
}

fn rodata_section(index: usize) -> String {
    if is_macho() {
        "__TEXT,__const".to_string()
    } else {
        format!(".rodata.rnx_str_{index}")
    }
}

fn target_features_value(f: &Function) -> Option<String> {
    if f.target_features.is_empty() {
        return None;
    }
    Some(
        f.target_features
            .iter()
            .map(|feat| format!("+{feat}"))
            .collect::<Vec<_>>()
            .join(","),
    )
}

pub(super) fn build_module<'ctx>(
    context: &'ctx Context,
    lir: &Module,
    name: &str,
    release: bool,
    debug: Option<&DebugInfo>,
    version: Option<&str>,
    used_foreign_shared: Option<&BTreeSet<(Arc<str>, Arc<str>)>>,
) -> Result<(LlModule<'ctx>, BTreeMap<Arc<str>, FunctionValue<'ctx>>), Diagnostic> {
    build_module_subset(context, lir, name, release, debug, None, version, used_foreign_shared)
}

struct FnFacts {
    dom: lir::licm::DominatorTree,
    loops: Vec<lir::licm::NaturalLoop>,
    exact: Vec<lir::bce::ExactCountLoop>,
    clone_candidate: bool,
}

fn has_float_or_vector_work(f: &Function) -> bool {
    let float_local = |t: &LirType| {
        matches!(t, LirType::F64(_) | LirType::F32(_) | LirType::Vec4f | LirType::Vec4i)
    };
    if f.params.iter().chain(f.locals.iter()).any(|t| float_local(t)) || float_local(&f.ret) {
        return true;
    }
    f.blocks.iter().flat_map(|b| b.instrs.iter()).any(|ins| match ins {
        Instr::Fma { .. }
        | Instr::VecArith { .. }
        | Instr::VecUnary { .. }
        | Instr::VecDot { .. } => true,
        Instr::Arith { kind: NumKind::Float(_), .. } => true,
        _ => false,
    })
}

fn fn_facts_for<'x>(
    facts: &'x mut Vec<Option<FnFacts>>,
    i: usize,
    f: &Function,
) -> &'x FnFacts {
    if facts[i].is_none() {
        let dom = lir::licm::compute_dominators(f);
        let loops = lir::licm::find_natural_loops(f, &dom);
        let clone_candidate = !loops.is_empty() || has_float_or_vector_work(f);
        let exact = lir::bce::exact_count_loops_with_dom(f, &dom, &loops);
        facts[i] = Some(FnFacts { dom, loops, exact, clone_candidate });
    }
    facts[i].as_ref().unwrap()
}

pub(super) fn build_module_subset<'ctx>(
    context: &'ctx Context,
    lir: &Module,
    name: &str,
    release: bool,
    debug: Option<&DebugInfo>,
    define: Option<&BTreeSet<usize>>,
    version: Option<&str>,
    used_foreign_shared: Option<&BTreeSet<(Arc<str>, Arc<str>)>>,
) -> Result<(LlModule<'ctx>, BTreeMap<Arc<str>, FunctionValue<'ctx>>), Diagnostic> {
    let module = context.create_module(name);
    let builder = context.create_builder();
    let mut funcs: BTreeMap<Arc<str>, FunctionValue<'ctx>> = BTreeMap::new();
    let mut versioned: BTreeMap<Arc<str>, FunctionValue<'ctx>> = BTreeMap::new();
    let bundles: &[version::CpuBundle] = version.map_or(&[], version::bundles_for_triple);
    let fat = !bundles.is_empty();
    let mut fn_facts: Vec<Option<FnFacts>> =
        (0..lir.functions.len()).map(|_| None).collect();
    for (fi, f) in lir.functions.iter().enumerate() {
        let i64t = context.i64_type();
        let v4f32 = context.f32_type().vec_type(4);
        let v4i32 = context.i32_type().vec_type(4);
        let meta_ty = |t: &LirType| -> BasicMetadataTypeEnum {
            match t {
                LirType::Vec4f => v4f32.into(),
                LirType::Vec4i => v4i32.into(),
                _ => i64t.into(),
            }
        };
        let params: Vec<_> = f.params.iter().map(meta_ty).collect();
        let fty = match &f.ret {
            LirType::Vec4f => v4f32.fn_type(&params, false),
            LirType::Vec4i => v4i32.fn_type(&params, false),
            LirType::Tuple(_) => {
                let fields: Vec<BasicTypeEnum> = lir::instr::flat_sig(&f.ret)
                    .iter()
                    .map(|t| match t {
                        LirType::Vec4f => v4f32.into(),
                        LirType::Vec4i => v4i32.into(),
                        _ => i64t.into(),
                    })
                    .collect();
                context.struct_type(&fields, false).fn_type(&params, false)
            }
            _ => i64t.fn_type(&params, false),
        };
        let fv = module.add_function(f.asm_export.as_deref().unwrap_or(&f.name), fty, None);
        // Spec 04_NUMERICS: strict `Float` rounds in two steps, hence
        // `fp-contract=off`. The attribute only sets the default for bare
        // instructions: strict ops are emitted bare and never fuse, while
        // `FastFloat` mul+add pairs are fused up front by LIR Fma
        // synthesis, so both backends lower the identical single-rounding
        // operation. Caveat, learned the hard way: LLVM-only rewrites
        // under reassoc/reciprocal (folding `x/C`, reordering add
        // chains) still fork bitwise agreement, so exact-checksum
        // FastFloat workloads must be canonicalized in LIR first (Fma
        // plus add-of-sub reassociation) with strict prologues; see
        // benches/README.md for the mandelbrot instance.
        let contract = context.create_string_attribute("fp-contract", "off");
        fv.add_attribute(inkwell::attributes::AttributeLoc::Function, contract);
        let no_tco = context.create_string_attribute("disable-tail-calls", "true");
        fv.add_attribute(inkwell::attributes::AttributeLoc::Function, no_tco);
        if let Some(value) = target_features_value(f) {
            let feats = context.create_string_attribute("target-features", &value);
            fv.add_attribute(inkwell::attributes::AttributeLoc::Function, feats);
        }
        if f.naked {
            let naked = context.create_enum_attribute(
                inkwell::attributes::Attribute::get_named_enum_kind_id("naked"),
                0,
            );
            fv.add_attribute(inkwell::attributes::AttributeLoc::Function, naked);
            let noinline = context.create_enum_attribute(
                inkwell::attributes::Attribute::get_named_enum_kind_id("noinline"),
                0,
            );
            fv.add_attribute(
                inkwell::attributes::AttributeLoc::Function,
                noinline,
            );
        }
        if !f.section.is_empty() {
            fv.set_section(Some(&f.section));
        } else if release {
            fv.set_section(Some(&text_section(&f.name)));
        }
        if f.align > 0 {
            fv.as_global_value().set_alignment(f.align as u32);
        }
        funcs.insert(Arc::clone(&f.name), fv);
        if fat
            && !f.naked
            && f.target_features.is_empty()
            && fn_facts_for(&mut fn_facts, fi, f).clone_candidate
        {
            let noinline_stub = context.create_enum_attribute(
                inkwell::attributes::Attribute::get_named_enum_kind_id("noinline"),
                0,
            );
            fv.add_attribute(inkwell::attributes::AttributeLoc::Function, noinline_stub);
            fv.remove_string_attribute(inkwell::attributes::AttributeLoc::Function, "disable-tail-calls");
            for bundle in bundles {
                let vname = version::clone_name(&f.name, bundle.suffix);
                let vfv = module.add_function(&vname, fty, None);
                let keep = context.create_string_attribute("fp-contract", "off");
                vfv.add_attribute(inkwell::attributes::AttributeLoc::Function, keep);
                let no_tco = context.create_string_attribute("disable-tail-calls", "true");
                vfv.add_attribute(inkwell::attributes::AttributeLoc::Function, no_tco);
                if let Some(cpu_name) = bundle.target_cpu {
                    let attr = context.create_string_attribute("target-cpu", cpu_name);
                    vfv.add_attribute(inkwell::attributes::AttributeLoc::Function, attr);
                }
                if let Some(feats) = bundle.target_features {
                    let attr = context.create_string_attribute("target-features", feats);
                    vfv.add_attribute(inkwell::attributes::AttributeLoc::Function, attr);
                }
                let noinline = context.create_enum_attribute(
                    inkwell::attributes::Attribute::get_named_enum_kind_id("noinline"),
                    0,
                );
                vfv.add_attribute(inkwell::attributes::AttributeLoc::Function, noinline);
                if release {
                    vfv.set_section(Some(&text_section(&f.name)));
                }
                versioned.insert(vname.into(), vfv);
            }
        }
    }
    let owned_used_foreign;
    let used_foreign = match used_foreign_shared {
        Some(shared) => shared,
        None => {
            owned_used_foreign = lir::instr::used_native_symbols_pairs(lir);
            &owned_used_foreign
        }
    };
    let mut foreigns: BTreeMap<(Arc<str>, Arc<str>), FunctionValue<'ctx>> = BTreeMap::new();
    let mut foreign_symbols = BTreeMap::new();
    for f in &lir.foreign {
        let key = (f.lib.clone(), f.symbol.clone());
        if !used_foreign.contains(&key) || foreigns.contains_key(&key) {
            continue;
        }
        if let Some(&fv) = foreign_symbols.get(&f.symbol) {
            foreigns.insert(key, fv);
            continue;
        }
        let i64t = context.i64_type();
        let i8t = context.i8_type();
        let f64t = context.f64_type();
        let f32t = context.f32_type();
        let ptr_t = context.ptr_type(inkwell::AddressSpace::default());
        let void_t = context.void_type();
        let mut cparams: Vec<BasicMetadataTypeEnum> = Vec::with_capacity(f.params.len());
        for p in &*f.params {
            cparams.push(match p {
                LirType::I64 | LirType::U64 | LirType::Any => i64t.into(),
                LirType::I8 | LirType::Bool => i8t.into(),
                LirType::F64(_) => f64t.into(),
                LirType::F32(_) => f32t.into(),
                LirType::Pointer(_) => ptr_t.into(),
                _ => {
                    return Err(Diagnostic::new(
                        Code::E108,
                        format!("foreign fn `{}` has non-C-ABI param", f.symbol),
                    ));
                }
            });
        }
        let cty = match &f.ret {
            LirType::Void => void_t.fn_type(&cparams, false),
            LirType::I64 | LirType::U64 => i64t.fn_type(&cparams, false),
            LirType::I8 | LirType::Bool => i8t.fn_type(&cparams, false),
            LirType::F64(_) => f64t.fn_type(&cparams, false),
            LirType::F32(_) => f32t.fn_type(&cparams, false),
            LirType::Pointer(_) => ptr_t.fn_type(&cparams, false),
            _ => {
                return Err(Diagnostic::new(
                    Code::E108,
                    format!("foreign fn `{}` has non-C-ABI return", f.symbol),
                ));
            }
        };
        // External C declaration: default LLVM calling convention is C,
        // linkage external, so the host linker resolves the symbol from -l libs.
        let fv = module.add_function(&f.symbol, cty, None);
        foreigns.insert(key, fv);
        foreign_symbols.insert(f.symbol.clone(), fv);
        let colliding = lir
            .functions
            .iter()
            .position(|u| u.asm_export.as_deref().unwrap_or(&u.name) == &*f.symbol);
        match colliding {
            Some(ui) if lir.functions[ui].asm_export.is_none() => {
                let user = funcs[&*lir.functions[ui].name];
                user.as_global_value()
                    .set_name(&format!("{}.__rnx_user", f.symbol));
                fv.as_global_value().set_name(&f.symbol);
            }
            Some(_) => {}
            None => {
                funcs.insert(Arc::clone(&f.symbol), fv);
            }
        }
    }
    let ptr_t = context.ptr_type(inkwell::AddressSpace::default());
    let i64t = context.i64_type();
    let f32t = context.f32_type();
    let void_t = context.void_type();
    module.add_function(
        "rnx_alloc",
        ptr_t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_free",
        void_t.fn_type(&[ptr_t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_print_str",
        void_t.fn_type(&[ptr_t.into(), i64t.into()], false),
        None,
    );
    module.add_function("rnx_print_i64", void_t.fn_type(&[i64t.into()], false), None);
    module.add_function(
        "rnx_panic",
        void_t.fn_type(&[ptr_t.into(), i64t.into()], false),
        None,
    );
    module.add_function("rnx_retain", void_t.fn_type(&[ptr_t.into()], false), None);
    module.add_function(
        "rnx_string_concat",
        ptr_t.fn_type(&[ptr_t.into(), ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_string_split",
        ptr_t.fn_type(&[ptr_t.into(), ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_regex_compile",
        i64t.fn_type(
            &[ptr_t.into(), i64t.into(), i64t.into(), i64t.into(), i64t.into()],
            false,
        ),
        None,
    );
    module.add_function("rnx_regex_error", ptr_t.fn_type(&[], false), None);
    module.add_function("rnx_regex_free", void_t.fn_type(&[i64t.into()], false), None);
    module.add_function(
        "rnx_regex_fail",
        void_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_regex_escape",
        ptr_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_regex_is_match",
        context.i8_type().fn_type(&[i64t.into(), ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_regex_capture_count",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_regex_group_names",
        ptr_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_regex_group_index",
        i64t.fn_type(&[i64t.into(), ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_regex_captures_spans",
        ptr_t.fn_type(&[i64t.into(), ptr_t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_regex_capture_texts",
        ptr_t.fn_type(&[i64t.into(), ptr_t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_regex_replace",
        ptr_t.fn_type(&[i64t.into(), ptr_t.into(), ptr_t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_regex_split",
        ptr_t.fn_type(&[i64t.into(), ptr_t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_string_eq",
        context
            .bool_type()
            .fn_type(&[ptr_t.into(), ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_string_cmp",
        i64t.fn_type(&[ptr_t.into(), ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_print_val",
        void_t.fn_type(&[i64t.into(), context.i32_type().into()], false),
        None,
    );
    module.add_function(
        "rnx_print_str",
        void_t.fn_type(&[ptr_t.into(), i64t.into()], false),
        None,
    );
    module.add_function("rnx_int_to_str", ptr_t.fn_type(&[i64t.into()], false), None);
    module.add_function("rnx_uint_to_str", ptr_t.fn_type(&[i64t.into()], false), None);
    module.add_function(
        "rnx_float_to_str",
        ptr_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_float32_to_str",
        ptr_t.fn_type(&[f32t.into()], false),
        None,
    );
    module.add_function(
        "rnx_bool_to_str",
        ptr_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function("rnx_any_to_str", ptr_t.fn_type(&[i64t.into()], false), None);
    module.add_function(
        "rnx_eq_any_str",
        i64t.fn_type(&[i64t.into(), ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_eq_any",
        i64t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_release_str",
        void_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_array_new",
        ptr_t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_array_push",
        void_t.fn_type(&[ptr_t.into(), i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_array_get",
        i64t.fn_type(&[ptr_t.into(), i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_array_get_unchecked",
        i64t.fn_type(&[ptr_t.into(), i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_array_set_unchecked",
        void_t.fn_type(
            &[ptr_t.into(), i64t.into(), i64t.into(), i64t.into()],
            false,
        ),
        None,
    );
    module.add_function(
        "rnx_array_set",
        void_t.fn_type(
            &[ptr_t.into(), i64t.into(), i64t.into(), i64t.into()],
            false,
        ),
        None,
    );
    module.add_function("rnx_array_len", i64t.fn_type(&[ptr_t.into()], false), None);
    module.add_function("rnx_string_len", i64t.fn_type(&[ptr_t.into()], false), None);
    module.add_function(
        "rnx_string_slice",
        ptr_t.fn_type(&[ptr_t.into(), i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_string_index_of",
        i64t.fn_type(&[ptr_t.into(), ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_string_index_of_from",
        i64t.fn_type(&[ptr_t.into(), ptr_t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_string_trim",
        ptr_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_string_char_code_at",
        i64t.fn_type(&[ptr_t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_string_from_char_code",
        ptr_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_array_pop",
        i64t.fn_type(&[ptr_t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_any_box",
        i64t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function("rnx_any_unbox", i64t.fn_type(&[i64t.into()], false), None);
    module.add_function(
        "rnx_any_unbox_heap",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_any_retain",
        void_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_any_release_box",
        void_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_any_release",
        void_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_any_release_ptr",
        void_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_heap_track",
        void_t.fn_type(&[i64t.into(), i64t.into(), i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_closure_new",
        ptr_t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_closure_set",
        void_t.fn_type(
            &[
                ptr_t.into(),
                i64t.into(),
                i64t.into(),
                i64t.into(),
                i64t.into(),
                ptr_t.into(),
                i64t.into(),
                ptr_t.into(),
            ],
            false,
        ),
        None,
    );
    module.add_function(
        "rnx_closure_release",
        void_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_thread_spawn_closure",
        i64t.fn_type(&[ptr_t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_thread_join_val",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_thread_join_err",
        ptr_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_task_await_val",
        i64t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_task_await_err",
        ptr_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function("rnx_pool_new", i64t.fn_type(&[i64t.into()], false), None);
    module.add_function(
        "rnx_thread_pool_submit_handle",
        ptr_t.fn_type(
            &[
                i64t.into(),
                i64t.into(),
                i64t.into(),
                i64t.into(),
                i64t.into(),
            ],
            false,
        ),
        None,
    );
    module.add_function(
        "rnx_thread_pool_submit_closure",
        ptr_t.fn_type(
            &[
                i64t.into(),
                i64t.into(),
                i64t.into(),
                i64t.into(),
                i64t.into(),
            ],
            false,
        ),
        None,
    );
    module.add_function(
        "rnx_thread_pool_parallel_closure",
        void_t.fn_type(
            &[
                i64t.into(),
                ptr_t.into(),
                i64t.into(),
                i64t.into(),
                i64t.into(),
            ],
            false,
        ),
        None,
    );
    module.add_function(
        "rnx_closure_register",
        void_t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_panic_str",
        void_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fatal_span",
        void_t.fn_type(&[ptr_t.into(), i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_report_fatal",
        context.i32_type().fn_type(&[], false),
        None,
    );
    module.add_function(
        "rnx_release_array",
        void_t.fn_type(&[ptr_t.into(), i64t.into(), ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_thread_spawn",
        i64t.fn_type(&[ptr_t.into(), ptr_t.into()], false),
        None,
    );
    module.add_function("rnx_thread_join", i64t.fn_type(&[i64t.into()], false), None);
    module.add_function("rnx_clock_monotonic_nanos", i64t.fn_type(&[], false), None);
    module.add_function("rnx_clock_wall_ms", i64t.fn_type(&[], false), None);
    module.add_function("rnx_dev_tick", i64t.fn_type(&[], false), None);
    module.add_function(
        "rnx_sleep_nanos",
        void_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function("rnx_crypto_random_u64", i64t.fn_type(&[], false), None);
    module.add_function(
        "rnx_crypto_aes_gcm_encrypt",
        ptr_t.fn_type(
            &[ptr_t.into(), ptr_t.into(), ptr_t.into(), ptr_t.into(), i64t.into()],
            false,
        ),
        None,
    );
    module.add_function(
        "rnx_crypto_aes_gcm_decrypt",
        ptr_t.fn_type(
            &[
                ptr_t.into(),
                ptr_t.into(),
                ptr_t.into(),
                ptr_t.into(),
                ptr_t.into(),
                i64t.into(),
            ],
            false,
        ),
        None,
    );
    module.add_function("rnx_crypto_ed25519_generate", ptr_t.fn_type(&[], false), None);
    module.add_function(
        "rnx_crypto_ed25519_public",
        ptr_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_crypto_ed25519_sign",
        ptr_t.fn_type(&[ptr_t.into(), ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_crypto_ed25519_verify",
        i64t.fn_type(&[ptr_t.into(), ptr_t.into(), ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_prng_seed",
        void_t.fn_type(&[ptr_t.into(), i64t.into()], false),
        None,
    );
    module.add_function("rnx_prng_next", i64t.fn_type(&[ptr_t.into()], false), None);
    module.add_function(
        "rnx_file_open",
        ptr_t.fn_type(&[ptr_t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_file_close",
        void_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_file_read_text",
        ptr_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_file_read_text_err",
        ptr_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_file_write_text",
        i64t.fn_type(&[ptr_t.into(), ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_file_flush",
        void_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_file_seek",
        i64t.fn_type(&[ptr_t.into(), i64t.into()], false),
        None,
    );
    module.add_function("rnx_file_tell", i64t.fn_type(&[ptr_t.into()], false), None);
    module.add_function(
        "rnx_file_lock",
        i64t.fn_type(&[ptr_t.into(), i64t.into()], false),
        None,
    );
    module.add_function("rnx_file_unlock", i64t.fn_type(&[ptr_t.into()], false), None);
    module.add_function("rnx_file_lock_err", ptr_t.fn_type(&[ptr_t.into()], false), None);
    module.add_function(
        "rnx_file_from_handle",
        i64t.fn_type(&[i64t.into(), i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_io_is_tty",
        context.bool_type().fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function("rnx_io_winsize", ptr_t.fn_type(&[], false), None);
    module.add_function("rnx_io_read_line", ptr_t.fn_type(&[], false), None);
    module.add_function(
        "rnx_io_set_raw",
        ptr_t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function("rnx_io_warn_missing_arg", void_t.fn_type(&[], false), None);
    module.add_function(
        "rnx_uefi_println",
        void_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_uefi_write",
        void_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    for name in [
        "rnx_wasi_println",
        "rnx_wasi_eprintln",
        "rnx_wasi_write",
        "rnx_wasi_ewrite",
    ] {
        module.add_function(name, void_t.fn_type(&[ptr_t.into()], false), None);
    }
    let bytes_2i = i64t.fn_type(&[ptr_t.into(), i64t.into()], false);
    let bytes_3i = void_t.fn_type(&[ptr_t.into(), i64t.into(), i64t.into()], false);
    for name in BYTES_READS {
        module.add_function(name, bytes_2i, None);
    }
    for name in BYTES_WRITES {
        module.add_function(name, bytes_3i, None);
    }
    module.add_function(
        "rnx_arena_new",
        ptr_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_arena_alloc",
        ptr_t.fn_type(&[ptr_t.into(), i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_arena_reset",
        void_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_arena_destroy",
        void_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function("rnx_arena_global_reset", void_t.fn_type(&[], false), None);
    module.add_function(
        "rnx_arena_generation",
        context.i32_type().fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_arena_track",
        void_t.fn_type(&[ptr_t.into(), ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_arena_pop_tracked",
        ptr_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_set_allocator",
        void_t.fn_type(&[ptr_t.into(), ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_set_panic_handler",
        void_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_arena_alloc_fn",
        ptr_t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_arena_free_fn",
        void_t.fn_type(&[ptr_t.into(), i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_bytes_alloc",
        ptr_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_bytes_free",
        void_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function("rnx_bytes_len", i64t.fn_type(&[ptr_t.into()], false), None);
    module.add_function(
        "rnx_bytes_data",
        ptr_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function("rnx_bytes_cap", i64t.fn_type(&[ptr_t.into()], false), None);
    module.add_function(
        "rnx_bytes_copy_within",
        void_t.fn_type(
            &[ptr_t.into(), i64t.into(), i64t.into(), i64t.into()],
            false,
        ),
        None,
    );
    module.add_function(
        "rnx_bytes_read_string",
        ptr_t.fn_type(&[ptr_t.into(), i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_bytes_write_string",
        i64t.fn_type(&[ptr_t.into(), i64t.into(), ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_file_read_bytes",
        i64t.fn_type(
            &[ptr_t.into(), ptr_t.into(), i64t.into(), i64t.into()],
            false,
        ),
        None,
    );
    module.add_function(
        "rnx_file_write_bytes",
        i64t.fn_type(
            &[ptr_t.into(), ptr_t.into(), i64t.into(), i64t.into()],
            false,
        ),
        None,
    );
    module.add_function(
        "rnx_path_exists",
        context.bool_type().fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_path_remove",
        context.bool_type().fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_exists",
        context.bool_type().fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_is_file",
        context.bool_type().fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_is_dir",
        context.bool_type().fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function("rnx_fs_stat", ptr_t.fn_type(&[ptr_t.into()], false), None);
    module.add_function(
        "rnx_fs_stat_err",
        ptr_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_read_dir",
        ptr_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_read_dir_err",
        ptr_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function("rnx_fs_glob", ptr_t.fn_type(&[ptr_t.into()], false), None);
    module.add_function(
        "rnx_fs_glob_err",
        ptr_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_read_link",
        ptr_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_read_link_err",
        ptr_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_canonicalize",
        ptr_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_canonicalize_err",
        ptr_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_remove",
        context.bool_type().fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_remove_err",
        ptr_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_remove_all",
        context.bool_type().fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_remove_all_err",
        ptr_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_mkdir_err",
        ptr_t.fn_type(&[ptr_t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_copy_err",
        ptr_t.fn_type(&[ptr_t.into(), ptr_t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_move_err",
        ptr_t.fn_type(&[ptr_t.into(), ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_rename_err",
        ptr_t.fn_type(&[ptr_t.into(), ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_truncate_err",
        ptr_t.fn_type(&[ptr_t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_chmod_err",
        ptr_t.fn_type(&[ptr_t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_symlink_err",
        ptr_t.fn_type(&[ptr_t.into(), ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_fsync_err",
        ptr_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_read_text",
        ptr_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_read_text_err",
        ptr_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_write_text",
        i64t.fn_type(&[ptr_t.into(), ptr_t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_write_text_err",
        ptr_t.fn_type(&[ptr_t.into(), ptr_t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_read_bytes",
        ptr_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_read_bytes_err",
        ptr_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_write_bytes",
        i64t.fn_type(&[ptr_t.into(), ptr_t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_write_bytes_err",
        ptr_t.fn_type(&[ptr_t.into(), ptr_t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_mmap",
        ptr_t.fn_type(&[ptr_t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_mmap_err",
        ptr_t.fn_type(&[ptr_t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_mmap_anon",
        ptr_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_mmap_anon_err",
        ptr_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_mmap_addr",
        i64t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_mmap_len",
        i64t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_mmap_flush",
        void_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_mmap_close",
        void_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_assert",
        void_t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_test_check",
        context.bool_type().fn_type(&[], false),
        None,
    );
    module.add_function(
        "rnx_test_event",
        void_t.fn_type(
            &[
                i64t.into(),
                i64t.into(),
                i64t.into(),
                i64t.into(),
                i64t.into(),
            ],
            false,
        ),
        None,
    );
    module.add_function("rnx_env_args_count", i64t.fn_type(&[], false), None);
    module.add_function(
        "rnx_env_args_get",
        ptr_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function("rnx_env_get", ptr_t.fn_type(&[ptr_t.into()], false), None);
    module.add_function(
        "rnx_env_has",
        context.bool_type().fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_env_set",
        void_t.fn_type(&[ptr_t.into(), ptr_t.into()], false),
        None,
    );
    module.add_function("rnx_env_cwd", ptr_t.fn_type(&[], false), None);
    module.add_function("rnx_host_version", ptr_t.fn_type(&[], false), None);
    module.add_function("rnx_env_exit", void_t.fn_type(&[i64t.into()], false), None);
    module.add_function(
        "rnx_net_connect_start",
        i64t.fn_type(&[ptr_t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_net_take_error",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_net_connect_wait",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_net_recv_or_wait",
        i64t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_net_send_or_wait",
        i64t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_net_recv_get",
        i64t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_net_send_buf",
        i64t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_net_recv_array",
        ptr_t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_bytes_to_array",
        ptr_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_bytes_from_array",
        ptr_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_net_error_text",
        ptr_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function("rnx_net_close", i64t.fn_type(&[i64t.into()], false), None);
    module.add_function(
        "rnx_net_listener_bind",
        i64t.fn_type(&[ptr_t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_net_listener_bind_reuseport",
        i64t.fn_type(&[ptr_t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_net_listener_port",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_net_listener_accept_start",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_net_listener_accept_wait",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_net_listener_close",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_tls_connect_start",
        i64t.fn_type(&[i64t.into(), ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_tls_handshake_start",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_tls_handshake_wait",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_tls_recv_or_wait",
        i64t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_tls_send_or_wait",
        i64t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_tls_recv_get",
        i64t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_tls_error_text",
        ptr_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function("rnx_tls_close", i64t.fn_type(&[i64t.into()], false), None);
    module.add_function("rnx_process_pid", i64t.fn_type(&[], false), None);
    module.add_function(
        "rnx_process_remove_env",
        void_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function("rnx_process_all_env_count", i64t.fn_type(&[], false), None);
    module.add_function(
        "rnx_process_all_env_get",
        ptr_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_process_chdir",
        i64t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_process_spawn",
        i64t.fn_type(
            &[
                ptr_t.into(),
                ptr_t.into(),
                ptr_t.into(),
                ptr_t.into(),
                i64t.into(),
                i64t.into(),
                i64t.into(),
            ],
            false,
        ),
        None,
    );
    module.add_function(
        "rnx_process_run",
        i64t.fn_type(
            &[
                ptr_t.into(),
                ptr_t.into(),
                ptr_t.into(),
                ptr_t.into(),
                i64t.into(),
                i64t.into(),
                i64t.into(),
            ],
            false,
        ),
        None,
    );
    module.add_function(
        "rnx_process_pid_of",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_process_write_stdin",
        i64t.fn_type(
            &[i64t.into(), ptr_t.into(), i64t.into(), i64t.into()],
            false,
        ),
        None,
    );
    module.add_function(
        "rnx_process_read_stdout",
        i64t.fn_type(
            &[i64t.into(), ptr_t.into(), i64t.into(), i64t.into()],
            false,
        ),
        None,
    );
    module.add_function(
        "rnx_process_read_stderr",
        i64t.fn_type(
            &[i64t.into(), ptr_t.into(), i64t.into(), i64t.into()],
            false,
        ),
        None,
    );
    module.add_function(
        "rnx_process_close_stdin",
        void_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_process_wait",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_process_try_wait",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_process_kill",
        i64t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_process_take_stdout",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_process_take_stderr",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_process_exit_code",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_process_forget",
        void_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function("rnx_os_platform", ptr_t.fn_type(&[], false), None);
    module.add_function("rnx_os_arch", ptr_t.fn_type(&[], false), None);
    module.add_function("rnx_os_hostname", ptr_t.fn_type(&[], false), None);
    module.add_function("rnx_os_tmpdir", ptr_t.fn_type(&[], false), None);
    module.add_function("rnx_os_homedir", ptr_t.fn_type(&[], false), None);
    module.add_function("rnx_os_cpu_count", i64t.fn_type(&[], false), None);
    module.add_function("rnx_os_uptime", i64t.fn_type(&[], false), None);
    module.add_function("rnx_cpu_features", i64t.fn_type(&[], false), None);
    module.add_function("rnx_cpu_has", i64t.fn_type(&[i64t.into()], false), None);
    module.add_function("__rnx_hw_register", i64t.fn_type(&[i64t.into(), i64t.into()], false), None);
    module.add_function("__rnx_hw_register_code", void_t.fn_type(&[i64t.into(), i64t.into()], false), None);
    module.add_function("__rnx_hw_enable", void_t.fn_type(&[], false), None);
    module.add_function("__rnx_hw_disable", void_t.fn_type(&[], false), None);
    module.add_function("__rnx_hw_enabled", i64t.fn_type(&[], false), None);
    module.add_function("__rnx_hw_end", void_t.fn_type(&[i64t.into()], false), None);
    module.add_function("__rnx_port_in", i64t.fn_type(&[i64t.into()], false), None);
    module.add_function("__rnx_port_out", void_t.fn_type(&[i64t.into(), i64t.into()], false), None);
    module.add_function("__rnx_asm_wait", void_t.fn_type(&[], false), None);
    module.add_function("__rnx_asm_pause", void_t.fn_type(&[], false), None);
    module.add_function("__rnx_asm_barrier", void_t.fn_type(&[], false), None);
    module.add_function("__rnx_sysreg_read", i64t.fn_type(&[i64t.into()], false), None);
    module.add_function("__rnx_sysreg_write", void_t.fn_type(&[i64t.into(), i64t.into()], false), None);
    module.add_function("__rnx_msr_read", i64t.fn_type(&[i64t.into()], false), None);
    module.add_function("__rnx_msr_write", void_t.fn_type(&[i64t.into(), i64t.into()], false), None);
    module.add_function("__rnx_cpuid", i64t.fn_type(&[i64t.into(), i64t.into(), i64t.into()], false), None);
    module.add_function("__rnx_rdtsc", i64t.fn_type(&[], false), None);
    module.add_function("__rnx_cr3_read", i64t.fn_type(&[], false), None);
    module.add_function("__rnx_cr3_write", void_t.fn_type(&[i64t.into()], false), None);
    module.add_function("__rnx_invlpg", void_t.fn_type(&[i64t.into()], false), None);
    module.add_function("__rnx_dc_cvac", void_t.fn_type(&[i64t.into()], false), None);
    module.add_function("__rnx_ic_ivau", void_t.fn_type(&[i64t.into()], false), None);
    module.add_function("__rnx_asm_dsb", void_t.fn_type(&[], false), None);
    module.add_function("__rnx_asm_dmb", void_t.fn_type(&[], false), None);
    module.add_function("__rnx_asm_isb", void_t.fn_type(&[], false), None);
    module.add_function("rnx_map_new", ptr_t.fn_type(&[], false), None);
    module.add_function(
        "rnx_map_set",
        void_t.fn_type(&[ptr_t.into(), ptr_t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_map_get",
        i64t.fn_type(&[ptr_t.into(), ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_map_has",
        context
            .bool_type()
            .fn_type(&[ptr_t.into(), ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_map_delete",
        context
            .bool_type()
            .fn_type(&[ptr_t.into(), ptr_t.into()], false),
        None,
    );
    module.add_function("rnx_map_len", i64t.fn_type(&[ptr_t.into()], false), None);
    module.add_function(
        "rnx_map_clear",
        void_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function("rnx_map_keys", ptr_t.fn_type(&[ptr_t.into()], false), None);
    module.add_function(
        "rnx_map_values",
        ptr_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function("rnx_gmap_new", ptr_t.fn_type(&[], false), None);
    module.add_function("rnx_gmap_free", void_t.fn_type(&[i64t.into()], false), None);
    module.add_function(
        "rnx_gmap_set",
        void_t.fn_type(&[i64t.into(), i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_gmap_get",
        i64t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_gmap_has",
        context
            .bool_type()
            .fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_gmap_delete",
        context
            .bool_type()
            .fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function("rnx_gmap_len", i64t.fn_type(&[i64t.into()], false), None);
    module.add_function(
        "rnx_gmap_clear",
        void_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function("rnx_gmap_keys", ptr_t.fn_type(&[i64t.into()], false), None);
    module.add_function(
        "rnx_gmap_values",
        ptr_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_gmap_next_key",
        i64t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_gmap_key_at",
        i64t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function("rnx_json_parse", i64t.fn_type(&[i64t.into()], false), None);
    module.add_function(
        "rnx_json_parse_typed",
        ptr_t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_json_stringify_into",
        i64t.fn_type(&[i64t.into(), i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_json_stringify",
        ptr_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_json_parse_err",
        ptr_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function("rnx_json_unwrap", i64t.fn_type(&[i64t.into()], false), None);
    module.add_function(
        "rnx_dns_lookup_start",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_dns_lookup_wait",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_dns_lookup_get",
        ptr_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_dns_lookup_error",
        ptr_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_release_map",
        void_t.fn_type(&[ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_sync_atomic_get",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_black_box_i64",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_sync_atomic_set",
        void_t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_sync_atomic_fetch_add",
        i64t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_sync_atomic_cas",
        context
            .bool_type()
            .fn_type(&[i64t.into(), i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_ptr_atomic_load_i64",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_ptr_atomic_load_i8",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_ptr_atomic_store_i64",
        void_t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_ptr_atomic_store_i8",
        void_t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_ptr_atomic_fetch_add_i64",
        i64t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_ptr_atomic_fetch_add_i8",
        i64t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_ptr_atomic_cas_i64",
        context
            .bool_type()
            .fn_type(&[i64t.into(), i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_array_sync_from_any",
        void_t.fn_type(&[i64t.into(), i64t.into(), i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_ptr_atomic_cas_i8",
        context
            .bool_type()
            .fn_type(&[i64t.into(), i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_sync_channel_send",
        void_t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_sync_channel_recv",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_sync_channel_try_recv",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_sync_channel_len",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_fs_pool_depth",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_sync_channel_drop",
        void_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function("rnx_debug_live_count", i64t.fn_type(&[], false), None);
    module.add_function(
        "rnx_defer_push",
        void_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function("rnx_defer_pop", i64t.fn_type(&[], false), None);
    module.add_function("rnx_defer_len", i64t.fn_type(&[], false), None);
    module.add_function("rnx_any_tag", i64t.fn_type(&[i64t.into()], false), None);
    module.add_function("rnx_obj_class", i64t.fn_type(&[i64t.into()], false), None);
    module.add_function("rnx_error_set", void_t.fn_type(&[i64t.into()], false), None);
    module.add_function(
        "rnx_async_reject",
        i64t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function("rnx_error_take", i64t.fn_type(&[], false), None);
    module.add_function("rnx_error_take_last", i64t.fn_type(&[], false), None);
    module.add_function("rnx_error_class", i64t.fn_type(&[i64t.into()], false), None);
    module.add_function("rnx_error_unbox", i64t.fn_type(&[i64t.into()], false), None);
    module.add_function("rnx_error_str", i64t.fn_type(&[i64t.into()], false), None);
    module.add_function(
        "rnx_error_release",
        void_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_report_uncaught",
        context.i32_type().fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_note_type",
        void_t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_note_fields",
        void_t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_note_namespace",
        void_t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_note_array_kind",
        void_t.fn_type(&[i64t.into(), i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_note_enum",
        void_t.fn_type(&[i64t.into(), i64t.into(), i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_io_pretty",
        i64t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function("rnx_type_name", i64t.fn_type(&[i64t.into()], false), None);
    module.add_function("rnx_typeof_any", i64t.fn_type(&[i64t.into()], false), None);
    module.add_function(
        "rnx_array_slice",
        i64t.fn_type(
            &[
                i64t.into(),
                i64t.into(),
                i64t.into(),
                i64t.into(),
                i64t.into(),
                i64t.into(),
            ],
            false,
        ),
        None,
    );
    module.add_function(
        "rnx_mutex_lock",
        void_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_mutex_unlock",
        void_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_mutex_try_lock",
        context.bool_type().fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_rwlock_read_lock",
        void_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_rwlock_read_unlock",
        void_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_rwlock_write_lock",
        void_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_rwlock_write_unlock",
        void_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_rwlock_try_read_lock",
        context.bool_type().fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_rwlock_try_write_lock",
        context.bool_type().fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_condvar_wait",
        void_t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_condvar_wait_timeout",
        context
            .bool_type()
            .fn_type(&[i64t.into(), i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_condvar_notify_one",
        void_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_condvar_notify_all",
        void_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_barrier_wait",
        context
            .bool_type()
            .fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "__rnx_sched_register",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "__rnx_sched_register3",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "__rnx_sched_signal",
        i64t.fn_type(&[i64t.into(), i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "__rnx_sched_signal_error",
        i64t.fn_type(&[i64t.into(), i64t.into(), i64t.into(), i64t.into()], false),
        None,
    );
    for name in [
        "rnx_error_message",
        "rnx_error_location",
        "rnx_error_backtrace",
        "rnx_error_kind",
        "rnx_error_origin",
        "rnx_error_frame_count",
        "rnx_error_record_release",
    ] {
        module.add_function(name, i64t.fn_type(&[i64t.into()], false), None);
    }
    module.add_function(
        "__rnx_sched_after",
        i64t.fn_type(
            &[i64t.into(), i64t.into(), i64t.into(), i64t.into()],
            false,
        ),
        None,
    );
    module.add_function(
        "__rnx_sched_drain",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function("__rnx_sched_poke", i64t.fn_type(&[], false), None);
    module.add_function(
        "__rnx_sched_wait_activity",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "__rnx_sync_evict",
        void_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "__rnx_sched_cancel",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "__rnx_future_start",
        i64t.fn_type(&[i64t.into(), i64t.into(), i64t.into(), i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "__rnx_future_poll",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "__rnx_future_cancel",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    for (name, arity) in [
        ("__rnx_reactor_bind_connect", 2usize),
        ("__rnx_reactor_bind_recv", 3),
        ("__rnx_reactor_bind_send", 3),
        ("__rnx_reactor_bind_recv_buf", 6),
        ("__rnx_reactor_bind_send_buf", 6),
        ("__rnx_reactor_cancel_task", 1),
        ("__rnx_reactor_bind_accept", 2),
        ("__rnx_reactor_bind_dns", 2),
        ("__rnx_reactor_bind_handshake", 2),
        ("__rnx_reactor_bind_tls_recv", 3),
        ("__rnx_reactor_bind_tls_send", 3),
    ] {
        module.add_function(
            name,
            i64t.fn_type(&vec![i64t.into(); arity], false),
            None,
        );
    }
    let v4f32 = context.f32_type().vec_type(4);
    module.add_function(
        "llvm.minnum.v4f32",
        v4f32.fn_type(&[v4f32.into(), v4f32.into()], false),
        None,
    );
    module.add_function(
        "llvm.maxnum.v4f32",
        v4f32.fn_type(&[v4f32.into(), v4f32.into()], false),
        None,
    );
    module.add_function(
        "llvm.sqrt.v4f32",
        v4f32.fn_type(&[v4f32.into()], false),
        None,
    );
    module.add_function(
        "rnx_thread_pool_init",
        void_t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_thread_pool_submit",
        void_t.fn_type(&[i64t.into(), i64t.into(), i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_thread_pool_parallel_for",
        void_t.fn_type(
            &[
                i64t.into(),
                i64t.into(),
                i64t.into(),
                i64t.into(),
                i64t.into(),
            ],
            false,
        ),
        None,
    );
    module.add_function(
        "rnx_thread_pool_join",
        void_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_thread_pool_shutdown",
        void_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_sync_channel_send_str",
        void_t.fn_type(&[i64t.into(), ptr_t.into()], false),
        None,
    );
    module.add_function(
        "rnx_sync_channel_send_obj",
        void_t.fn_type(
            &[i64t.into(), ptr_t.into(), i64t.into(), ptr_t.into()],
            false,
        ),
        None,
    );
    module.add_function(
        "rnx_sync_channel_send_array",
        void_t.fn_type(
            &[i64t.into(), ptr_t.into(), i64t.into(), ptr_t.into()],
            false,
        ),
        None,
    );
    module.add_function("rnx_math_sqrt", i64t.fn_type(&[i64t.into()], false), None);
    module.add_function("rnx_math_sin", i64t.fn_type(&[i64t.into()], false), None);
    module.add_function("rnx_math_cos", i64t.fn_type(&[i64t.into()], false), None);
    module.add_function("rnx_math_tan", i64t.fn_type(&[i64t.into()], false), None);
    module.add_function(
        "rnx_math_atan2",
        i64t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_math_pow",
        i64t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function("rnx_math_floor", i64t.fn_type(&[i64t.into()], false), None);
    module.add_function("rnx_math_ceil", i64t.fn_type(&[i64t.into()], false), None);
    module.add_function("rnx_math_round", i64t.fn_type(&[i64t.into()], false), None);
    module.add_function("rnx_math_log", i64t.fn_type(&[i64t.into()], false), None);
    module.add_function("rnx_float_nan", i64t.fn_type(&[], false), None);
    module.add_function(
        "rnx_float_to_bits",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_float_from_bits",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_float_fma",
        i64t.fn_type(&[i64t.into(), i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_float32_to_bits",
        i64t.fn_type(&[f32t.into()], false),
        None,
    );
    module.add_function(
        "rnx_float32_from_bits",
        f32t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_genref_create",
        i64t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function("rnx_genref_get", i64t.fn_type(&[i64t.into()], false), None);
    module.add_function("rnx_genref_get_borrowed", i64t.fn_type(&[i64t.into()], false), None);
    module.add_function(
        "rnx_genref_invalidate",
        void_t.fn_type(&[i64t.into()], false),
        None,
    );
    module.add_function("__rnx_tls_load", i64t.fn_type(&[i64t.into()], false), None);
    module.add_function(
        "__rnx_tls_store",
        void_t.fn_type(&[i64t.into(), i64t.into()], false),
        None,
    );
    module.add_function(
        "rnx_release",
        void_t.fn_type(&[ptr_t.into(), i64t.into(), ptr_t.into()], false),
        None,
    );
    let debug = if release { None } else { debug };
    let mut active: Option<ActiveDebug<'ctx>> = None;
    if let Some(info) = debug {
        active = Some(start_debug(context, &module, lir, info, &funcs, define)?);
    }
    let strings = Arc::new(declare_strings(context, &module, lir, release)?);
    let cells = Arc::new(declare_cells(context, &module, lir));
    let bytes_fns = Arc::new(bytes_fns_map(&module));
    let mut funcs_overlay: BTreeMap<Arc<str>, FunctionValue<'ctx>> = BTreeMap::new();
    for (key, sym) in [
        ("__rnx_sched_register", "__rnx_sched_register"),
        ("__rnx_sched_register3", "__rnx_sched_register3"),
        ("__rnx_sched_signal", "__rnx_sched_signal"),
        ("__rnx_sched_signal_error", "__rnx_sched_signal_error"),
        ("__rnx_error_record_message", "rnx_error_message"),
        ("__rnx_error_record_location", "rnx_error_location"),
        ("__rnx_error_record_backtrace", "rnx_error_backtrace"),
        ("__rnx_error_record_kind", "rnx_error_kind"),
        ("__rnx_error_record_origin", "rnx_error_origin"),
        ("__rnx_error_record_frame_count", "rnx_error_frame_count"),
        ("__rnx_error_record_release", "rnx_error_record_release"),
        ("__rnx_async_reject", "rnx_async_reject"),
        ("__rnx_error_take_last", "rnx_error_take_last"),
        ("__rnx_sched_after", "__rnx_sched_after"),
        ("__rnx_sched_drain", "__rnx_sched_drain"),
        ("__rnx_sched_poke", "__rnx_sched_poke"),
        ("__rnx_sched_wait_activity", "__rnx_sched_wait_activity"),
        ("__rnx_sync_evict", "__rnx_sync_evict"),
        ("__rnx_sched_cancel", "__rnx_sched_cancel"),
        ("__rnx_future_start", "__rnx_future_start"),
        ("__rnx_future_poll", "__rnx_future_poll"),
        ("__rnx_future_cancel", "__rnx_future_cancel"),
        ("__rnx_reactor_bind_connect", "__rnx_reactor_bind_connect"),
        ("__rnx_reactor_bind_recv", "__rnx_reactor_bind_recv"),
        ("__rnx_reactor_bind_send", "__rnx_reactor_bind_send"),
        ("__rnx_reactor_bind_recv_buf", "__rnx_reactor_bind_recv_buf"),
        ("__rnx_reactor_bind_send_buf", "__rnx_reactor_bind_send_buf"),
        ("__rnx_reactor_cancel_task", "__rnx_reactor_cancel_task"),
        ("__rnx_reactor_bind_accept", "__rnx_reactor_bind_accept"),
        ("__rnx_reactor_bind_dns", "__rnx_reactor_bind_dns"),
        ("__rnx_reactor_bind_handshake", "__rnx_reactor_bind_handshake"),
        ("__rnx_reactor_bind_tls_recv", "__rnx_reactor_bind_tls_recv"),
        ("__rnx_reactor_bind_tls_send", "__rnx_reactor_bind_tls_send"),
    ] {
        let fv = module.get_function(sym).ok_or_else(|| {
            Diagnostic::new(Code::E108, format!("llvm jit: missing runtime symbol `{sym}`"))
        })?;
        funcs_overlay.insert(Arc::from(key), fv);
    }
    let funcs_overlay = Arc::new(funcs_overlay);
    let funcs = Arc::new(funcs);
    let foreigns = Arc::new(foreigns);
    let symbols = resolve_runtime_symbols(&module)?;
    emit_closure_dispatch(context, &module, lir, &funcs, define)?;
    let dtor_adapters = emit_dtor_adapters(context, &module, lir, &funcs, define)?;
    let mut tier_decl: Option<FunctionValue<'ctx>> = None;
    for (i, f) in lir.functions.iter().enumerate() {
        if !define.is_none_or(|d| d.contains(&i)) {
            continue;
        }
        let loc = if let Some(dbg) = active.as_ref() {
            match dbg.subs.get(&*f.name) {
                Some(sp) => {
                    use inkwell::debug_info::AsDIScope;
                    let (line, col) = debug
                        .and_then(|d| d.lines.get(&*f.name).copied())
                        .unwrap_or((1, 1));
                    Some(dbg.builder.create_debug_location(
                        context,
                        line,
                        col,
                        sp.as_debug_info_scope(),
                        None,
                    ))
                }
                None => None,
            }
        } else {
            None
        };
        let facts = fn_facts_for(&mut fn_facts, i, f);
        if fat && !f.naked && f.target_features.is_empty() && facts.clone_candidate {
            let features_fn = match tier_decl {
                Some(decl) => decl,
                None => {
                    let decl = module
                        .get_function("rnx_cpu_features")
                        .unwrap_or_else(|| {
                            module.add_function(
                                "rnx_cpu_features",
                                context.i64_type().fn_type(&[], false),
                                None,
                            )
                        });
                    tier_decl = Some(decl);
                    decl
                }
            };
            let stub = funcs[&*f.name];
            let mut vmap = (*funcs).clone();
            let mut targets = Vec::with_capacity(bundles.len());
            for bundle in bundles {
                let vname = version::clone_name(&f.name, bundle.suffix);
                let vfv = versioned.get(vname.as_str()).copied().ok_or_else(|| {
                    Diagnostic::new(Code::E108, format!("clone codegen missing `{vname}`"))
                })?;
                vmap.insert(vname.clone().into(), vfv);
                let mut shadow = f.clone();
                shadow.name = vname.into();
                let vfuncs = Arc::new(vmap.clone());
                lower_fn(
                    context, &builder, &module, lir, &vfuncs, &foreigns, &shadow, release, loc, &strings,
                    &cells, &bytes_fns, &symbols, &dtor_adapters, &funcs_overlay, &facts.dom, &facts.loops,
                    &facts.exact,
                )?;
                targets.push(vfv);
            }
            version::synthesize_dispatch(context, &module, stub, &targets, bundles, features_fn)?;
            continue;
        }
        lower_fn(context, &builder, &module, lir, &funcs, &foreigns, f, release, loc, &strings, &cells, &bytes_fns, &symbols, &dtor_adapters, &funcs_overlay, &facts.dom, &facts.loops, &facts.exact)?;
    }
    if let Some(dbg) = active {
        dbg.builder.finalize();
    }
    mark_pure_runtime_fns(context, &module);
    Ok((module, (*funcs).clone()))
}

pub(super) fn check_supported(lir: &Module, f: &Function) -> Result<(), Diagnostic> {
    let bad =
        |what: &str| Diagnostic::new(Code::E108, format!("llvm subset: {what} in `{}`", f.name));
    for t in f.params.iter().chain(f.locals.iter()) {
        if !matches!(
            t,
            LirType::I64
                | LirType::U64
                | LirType::Bool
                | LirType::I8
                | LirType::F64(_)
                | LirType::F32(_)
                | LirType::Null
                | LirType::Obj(_)
                | LirType::GenRef(_)
                | LirType::Pointer(_)
                | LirType::Pool
                | LirType::Vec4f
                | LirType::Vec4i
                | LirType::Str
                | LirType::Array(_)
                | LirType::Enum(_)
                | LirType::Any
                | LirType::Closure
                | LirType::Tuple(_)
                | LirType::Range
                | LirType::Error
        ) {
            return Err(bad("non-scalar local"));
        }
    }
    if !matches!(
        f.ret,
        LirType::I64
            | LirType::Bool
            | LirType::I8
            | LirType::F64(_)
            | LirType::F32(_)
            | LirType::Any
            | LirType::Void
            | LirType::Obj(_)
            | LirType::Str
            | LirType::Array(_)
            | LirType::Enum(_)
            | LirType::Vec4f
            | LirType::Vec4i
            | LirType::Closure
            | LirType::Tuple(_)
            | LirType::Range
            | LirType::Error
    ) {
        return Err(bad("non-scalar return"));
    }
    for b in &f.blocks {
        for ins in &b.instrs {
            match ins {
                Instr::Const { lit, .. } => match lit {
                    Lit::Int(_) | Lit::UInt(_) | Lit::Bool(_) | Lit::Null | Lit::Str(_) | Lit::Float(..) => {}
                },
                Instr::Concat { .. } | Instr::ToStr { .. } | Instr::Convert { .. } => {}
                Instr::Cast { .. } => {}
                Instr::Copy { dst, src, .. } => {
                    let dinfo = f.locals.get(*dst as usize);
                    let sinfo = f.locals.get(*src as usize);
                    match (dinfo, sinfo) {
                        (Some(LirType::Obj(_)), Some(LirType::Obj(_))) => {}
                        (Some(LirType::Str), Some(LirType::Str)) => {}
                        (Some(LirType::Array(_)), Some(LirType::Array(_))) => {}
                        (Some(LirType::Enum(_)), Some(LirType::Enum(_))) => {}
                        (Some(LirType::Obj(_)), Some(LirType::Any))
                        | (Some(LirType::Any), Some(LirType::Obj(_)))
                        | (Some(LirType::Array(_)), Some(LirType::Any))
                        | (Some(LirType::Any), Some(LirType::Array(_)))
                        | (Some(LirType::Enum(_)), Some(LirType::Any))
                        | (Some(LirType::Any), Some(LirType::Enum(_)))
                        | (Some(LirType::Obj(_)), Some(LirType::Null))
                        | (Some(LirType::Array(_)), Some(LirType::Null))
                        | (Some(LirType::Enum(_)), Some(LirType::Null))
                        | (Some(LirType::Null), Some(LirType::Enum(_))) => {}
                        (Some(LirType::Obj(_)), _) | (_, Some(LirType::Obj(_))) => {
                            return Err(bad("mixed object copy"));
                        }
                        (Some(LirType::Array(_)), _) | (_, Some(LirType::Array(_))) => {
                            return Err(bad("mixed array copy"));
                        }
                        (Some(LirType::Enum(_)), _) | (_, Some(LirType::Enum(_))) => {
                            return Err(bad("mixed enum copy"));
                        }
                        _ => {}
                    }
                }
                Instr::Arith { .. }
                | Instr::Fma { .. }
                | Instr::Cmp { .. }
                | Instr::Not { .. }
                | Instr::Neg { .. } => {}
                Instr::ObjNew {
                    class,
                    instance_size: size,
                    ..
                } => match lir.classes.get(*class) {
                    Some(c) if *size == instance_size(c.fields.len()) => {}
                    _ => return Err(bad("bad class alloc")),
                },
                Instr::ObjNewArena {
                    class,
                    instance_size: size,
                    ..
                } => match lir.classes.get(*class) {
                    Some(c) if *size == instance_size(c.fields.len()) => {}
                    _ => return Err(bad("bad class alloc")),
                },
                Instr::StackAlloc {
                    class,
                    instance_size: size,
                    ..
                } => match lir.classes.get(*class) {
                    Some(c) if *size == instance_size(c.fields.len()) => {}
                    _ => return Err(bad("bad class alloc")),
                },
                Instr::GetField { obj, field, .. } => match obj_local(lir, f, *obj) {
                    Some((ci, _)) if *field < lir.classes[ci].fields.len() => {}
                    _ => return Err(bad("bad field load")),
                },
                Instr::SetField { obj, field, .. } => match obj_local(lir, f, *obj) {
                    Some((ci, _)) if *field < lir.classes[ci].fields.len() => {}
                    _ => return Err(bad("bad field store")),
                },
                Instr::GetFieldByName { obj, field, .. }
                | Instr::SetFieldByName { obj, field, .. } => {
                    if named_field(lir, f, *obj, field).is_none() {
                        return Err(bad("unresolved field"));
                    }
                }
                Instr::Retain { obj, .. } => {
                    if obj_local(lir, f, *obj).is_none()
                        && !matches!(
                            f.locals.get(*obj as usize),
                            Some(LirType::Str)
                                | Some(LirType::Array(_))
                                | Some(LirType::Enum(_))
                                | Some(LirType::Any)
                                | Some(LirType::Error)
                                | Some(LirType::Obj(_))
                                | Some(LirType::Closure)
                        )
                    {
                        return Err(bad("retain of non-object"));
                    }
                }
                Instr::Release { obj, .. } => {
                    if obj_local(lir, f, *obj).is_none()
                        && !matches!(
                            f.locals.get(*obj as usize),
                            Some(LirType::Str)
                                | Some(LirType::Array(_))
                                | Some(LirType::Enum(_))
                                | Some(LirType::Any)
                                | Some(LirType::Error)
                                | Some(LirType::Obj(_))
                                | Some(LirType::Closure)
                        )
                    {
                        return Err(bad("release of non-object"));
                    }
                }
                Instr::ReleaseAs { obj: _, class, .. } => {
                    if lir.classes.get(*class).is_none() {
                        return Err(bad("release of unknown class"));
                    }
                }
                Instr::ArrayNew { .. }
                | Instr::ArrayPush { .. }
                | Instr::ArrayGet { .. }
                | Instr::ArraySet { .. }
                | Instr::ArrayLen { .. } => {}
                Instr::PtrLoad { dst, .. } => match f.locals.get(*dst as usize) {
                    Some(LirType::I64)
                    | Some(LirType::U64)
                    | Some(LirType::I8)
                    | Some(LirType::F64(_))
                    | Some(LirType::F32(_))
                    | Some(LirType::Bool) => {}
                    _ => return Err(bad("pointer load needs an Int, Float, or Bool slot")),
                },
                Instr::PtrStore { val, .. } => match f.locals.get(*val as usize) {
                    Some(LirType::I64)
                    | Some(LirType::U64)
                    | Some(LirType::I8)
                    | Some(LirType::F64(_))
                    | Some(LirType::F32(_))
                    | Some(LirType::Bool) => {}
                    _ => return Err(bad("pointer store needs an Int, Float, or Bool value")),
                },
                Instr::ClosureNew { captures, .. } => {
                    for c in captures {
                        match f.locals.get(*c as usize) {
                            Some(LirType::I64)
                            | Some(LirType::U64)
                            | Some(LirType::Bool)
                            | Some(LirType::Str)
                            | Some(LirType::Closure)
                            | Some(LirType::Null) => {}
                            Some(LirType::Obj(_)) => {}
                            Some(LirType::Array(inner)) if llvm_array_capturable(inner) => {}
                            _ => return Err(bad("closure captures unsupported value")),
                        }
                    }
                }
                Instr::ReleaseField { obj, field, .. } => match obj_local(lir, f, *obj) {
                    Some((ci, _)) if *field < lir.classes[ci].fields.len() => {}
                    _ => return Err(bad("bad field release")),
                },
                Instr::GenRefOf { obj, .. } | Instr::GenRefInvalidate { obj, .. } => {
                    if obj_local(lir, f, *obj).is_none() {
                        return Err(bad("genref of non-object"));
                    }
                }
                Instr::GenRefEmpty { .. } | Instr::GenRefGet { .. } => {}
                Instr::ThreadSpawn { .. } | Instr::ThreadJoin { .. } => {}
                Instr::VecNew { .. }
                | Instr::VecSplat { .. }
                | Instr::VecExtract { .. }
                | Instr::VecInsert { .. }
                | Instr::VecArith { .. }
                | Instr::VecUnary { .. }
                | Instr::VecDot { .. } => {}
                Instr::PoolInit { .. }
                | Instr::PoolSubmit { .. }
                | Instr::PoolParallelFor { .. }
                | Instr::PoolJoin { .. }
                | Instr::PoolShutdown { .. } => {}
                Instr::EnumNew {
                    dst: _,
                    enu,
                    variant,
                    payload,
                    ..
                } => match lir.enums.get(*enu) {
                    Some(d) => match d.variants.get(*variant) {
                        Some(v) if v.payload.len() == payload.len() => {}
                        _ => return Err(bad("bad enum variant")),
                    },
                    None => return Err(bad("unknown enum")),
                },
                Instr::EnumPayload { scrut, index, .. } => match f.locals.get(*scrut as usize) {
                    Some(LirType::Enum(ei)) => match lir.enums.get(*ei) {
                        Some(d) if *index < enum_max_payloads(d) => {}
                        _ => return Err(bad("bad enum payload")),
                    },
                    _ => return Err(bad("payload of non-enum")),
                },
                Instr::EnumTag { scrut, .. } => {
                    if !matches!(f.locals.get(*scrut as usize), Some(LirType::Enum(_))) {
                        return Err(bad("tag of non-enum"));
                    }
                }
                Instr::Call(call) => {
                    let target = &call.target;
                    let span = &call.span;
                    let supported = matches!(target, CallTarget::Fn(_))
                        || matches!(target, CallTarget::Foreign { .. })
                        || matches!(target, CallTarget::Value(_))
                        || matches!(target, CallTarget::Builtin(n) if &**n == "streq" || &**n == "strcmp" || &**n == "assert" || &**n == "__testCheck" || &**n == "__rnx_cpu_features" || &**n == "__rnx_cpu_has" || &**n == "__rnx_hw_register" || &**n == "__rnx_hw_register_code" || &**n == "__rnx_set_global_allocator" || &**n == "__rnx_set_panic_handler" || &**n == "__rnx_hw_enable" || &**n == "__rnx_hw_disable" || &**n == "__rnx_hw_enabled" || &**n == "__rnx_hw_end" || &**n == "__rnx_port_in" || &**n == "__rnx_port_out" || &**n == "__rnx_asm_wait" || &**n == "__rnx_asm_pause" || &**n == "__rnx_asm_barrier" || &**n == "__rnx_sysreg_read" || &**n == "__rnx_sysreg_write" || &**n == "__rnx_msr_read" || &**n == "__rnx_msr_write" || &**n == "__rnx_cpuid" || &**n == "__rnx_rdtsc" || &**n == "__rnx_cr3_read" || &**n == "__rnx_cr3_write" || &**n == "__rnx_invlpg" || &**n == "__rnx_dc_cvac" || &**n == "__rnx_ic_ivau" || &**n == "__rnx_asm_dsb" || &**n == "__rnx_asm_dmb" || &**n == "__rnx_asm_isb" || frontend::runtime::is_runtime_symbol(n));
                    if !supported {
                        return Err(match target {
                            CallTarget::Dyn { method, .. } => Diagnostic::new(
                                Code::E108,
                                format!("method `{method}` on a value of unknown type is not supported in native builds"),
                            )
                            .with_span(*span)
                            .with_hint("annotate the receiver type, e.g. `let hs: Array<Thread> = []`, so the call resolves statically"),
                            _ => bad("indirect call"),
                        });
                    }
                }
                Instr::Defer { .. } | Instr::RunDefers { .. } => {}
                Instr::InlineAsm(_) => {}
                Instr::AsmLabel { .. } => {}
                Instr::StaticLoad { slot, .. } | Instr::StaticStore { slot, .. } => {
                    if *slot >= lir.statics.len() {
                        return Err(bad("static slot out of range"));
                    }
                }
                Instr::TlsLoad { slot, .. } | Instr::TlsStore { slot, .. } => {
                    if *slot >= lir.statics.len() {
                        return Err(bad("tls slot out of range"));
                    }
                }
                Instr::AddrOf { .. } => {
                    return Err(bad(
                        "address of a stack local is not supported in native codegen; use `Pointer.fromAddress` with a real address",
                    ));
                }
                _ => return Err(bad("unsupported instr")),
            }
        }
        match &b.term {
            Terminator::Ret(_)
            | Terminator::Br(_)
            | Terminator::BrIf { .. }
            | Terminator::Unreachable { .. } => {}
            Terminator::Throw { src, catch, .. } => {
                if catch.is_some() {
                    match f.locals.get(*src as usize) {
                        Some(LirType::Str)
                        | Some(LirType::Error)
                        | Some(LirType::I64)
                        | Some(LirType::I8)
                        | Some(LirType::F64(_))
                        | Some(LirType::F32(_))
                        | Some(LirType::Bool)
                        | Some(LirType::Obj(_)) => {}
                        _ => return Err(bad("throw payload")),
                    }
                }
            }
            Terminator::BrErr { .. } => {}
            Terminator::Switch { cases, .. } => {
                for (pat, _) in cases {
                    match pat {
                        SwitchPat::Int(_) | SwitchPat::Enum { .. } | SwitchPat::Is { .. } => {}
                        _ => return Err(bad("switch pattern")),
                    }
                }
            }
            _ => return Err(bad("unsupported terminator")),
        }
    }
    Ok(())
}

fn declare_cells<'a>(
    context: &'a Context,
    module: &LlModule<'a>,
    lir: &Module,
) -> Vec<inkwell::values::GlobalValue<'a>> {
    let i64t = context.i64_type();
    let mut out = Vec::with_capacity(lir.statics.len());
    for (i, _) in lir.statics.iter().enumerate() {
        let gv = module.add_global(i64t, None, &format!("rnx_cell_{i}"));
        gv.set_initializer(&i64t.const_zero());
        gv.set_linkage(inkwell::module::Linkage::Private);
        out.push(gv);
    }
    out
}

fn declare_strings<'a>(
    context: &'a Context,
    module: &LlModule<'a>,
    lir: &Module,
    release: bool,
) -> Result<BTreeMap<String, inkwell::values::GlobalValue<'a>>, Diagnostic> {
    use std::collections::BTreeSet;
    let mut texts = BTreeSet::new();
    texts.insert(" ".to_string());
    texts.insert("\n".to_string());
    texts.insert("vector lane out of range".to_string());
    texts.insert("division by zero".to_string());
    texts.insert("got null or a value of the wrong type".to_string());
    texts.insert("len of null".to_string());
    texts.insert("field of null".to_string());
    texts.insert("field-set on null".to_string());
    texts.insert("arena allocation failed".to_string());
    for f in &lir.functions {
        for b in &f.blocks {
            lir::instr::walk_instrs(&b.instrs, &mut |ins| {
                if let Instr::Const {
                    lit: Lit::Str(s), ..
                } = ins
                {
                    texts.insert(s.to_string());
                }
            });
        }
    }
    for c in &lir.classes {
        texts.insert(c.name.rsplit('.').next().unwrap_or(&c.name).to_string());
        texts.insert(lir::instr::pretty_field_desc(c));
    }
    for (name, ns) in &lir.namespaces {
        let _ = name;
        texts.insert(lir::instr::pretty_namespace_desc(ns));
    }
    for e in &lir.enums {
        for v in &e.variants {
            texts.insert(lir::instr::pretty_variant_desc(v));
        }
    }
    let i32t = context.i32_type();
    let i64t = context.i64_type();
    let i8t = context.i8_type();
    let mut out = BTreeMap::new();
    for (n, text) in texts.into_iter().enumerate() {
        let bytes = text.as_bytes();
        let arr_vals: Vec<_> = bytes
            .iter()
            .chain(std::iter::once(&0u8))
            .map(|b| i8t.const_int(*b as u64, false))
            .collect();
        let arr = i8t.const_array(&arr_vals);
        let ty = context.struct_type(
            &[
                i32t.into(),
                i32t.into(),
                i64t.into(),
                i64t.into(),
                i64t.into(),
                arr.get_type().into(),
            ],
            false,
        );
        let init = ty.const_named_struct(&[
            i32t.const_int(0xFFFF_FFFF, false).into(),
            i32t.const_int(if text.is_ascii() { 1 } else { 2 }, false)
                .into(),
            i64t.const_zero().into(),
            i64t.const_int(bytes.len() as u64, false).into(),
            i64t.const_int(text.chars().count() as u64 + 1, false)
                .into(),
            arr.into(),
        ]);
        let gv = module.add_global(ty, None, &format!("rnx_str_{n}"));
        if release {
            gv.set_section(Some(&rodata_section(n)));
        }
        gv.set_initializer(&init);
        gv.set_linkage(inkwell::module::Linkage::Private);
        out.insert(text, gv);
    }
    Ok(out)
}

fn stack_locals(f: &Function) -> Vec<bool> {
    fn ensure(set: &mut Vec<bool>, l: Local) {
        if (l as usize) >= set.len() {
            set.resize(l as usize + 1, false);
        }
    }
    fn contains(set: &[bool], l: Local) -> bool {
        set.get(l as usize).copied().unwrap_or(false)
    }
    fn insert(set: &mut Vec<bool>, l: Local) -> bool {
        ensure(set, l);
        let was = set[l as usize];
        set[l as usize] = true;
        !was
    }
    let mut set: Vec<bool> = vec![false; f.locals.len()];
    for block in &f.blocks {
        for ins in &block.instrs {
            if let Instr::StackAlloc { dst, .. } = ins {
                insert(&mut set, *dst);
            }
        }
    }
    let mut changed = true;
    while changed {
        changed = false;
        for block in &f.blocks {
            for ins in &block.instrs {
                if let Instr::Copy { dst, src, .. } | Instr::Cast { dst, src, .. } = ins {
                    if contains(&set, *src) && insert(&mut set, *dst) {
                        changed = true;
                    }
                    if contains(&set, *dst) && insert(&mut set, *src) {
                        changed = true;
                    }
                }
            }
        }
    }
    set
}

#[allow(clippy::too_many_arguments)]
const BYTES_READS: [&str; 16] = [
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

const BYTES_WRITES: [&str; 11] = [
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
];

const BYTES_SINGLE: [&str; 12] = [
    "rnx_bytes_alloc",
    "rnx_bytes_free",
    "rnx_bytes_len",
    "rnx_bytes_cap",
    "rnx_bytes_data",
    "rnx_bytes_to_array",
    "rnx_bytes_from_array",
    "rnx_bytes_copy_within",
    "rnx_bytes_read_string",
    "rnx_bytes_write_string",
    "rnx_file_read_bytes",
    "rnx_file_write_bytes",
];

const CRYPTO_FNS: [&str; 6] = [
    "rnx_crypto_aes_gcm_encrypt",
    "rnx_crypto_aes_gcm_decrypt",
    "rnx_crypto_ed25519_generate",
    "rnx_crypto_ed25519_public",
    "rnx_crypto_ed25519_sign",
    "rnx_crypto_ed25519_verify",
];

const ARENA_FNS: [&str; 12] = [
    "rnx_arena_new",
    "rnx_arena_alloc",
    "rnx_arena_reset",
    "rnx_arena_generation",
    "rnx_arena_track",
    "rnx_arena_pop_tracked",
    "rnx_arena_destroy",
    "rnx_arena_global_reset",
    "rnx_set_allocator",
    "rnx_set_panic_handler",
    "rnx_arena_alloc_fn",
    "rnx_arena_free_fn",
];

const FLOAT_FNS: [&str; 7] = [
    "rnx_float_nan",
    "rnx_float_to_bits",
    "rnx_float_from_bits",
    "rnx_float_fma",
    "rnx_float32_to_bits",
    "rnx_float32_from_bits",
    "rnx_float32_to_str",
];

const REGEX_FNS: [&str; 13] = [
    "rnx_regex_compile",
    "rnx_regex_error",
    "rnx_regex_free",
    "rnx_regex_escape",
    "rnx_regex_fail",
    "rnx_regex_is_match",
    "rnx_regex_capture_count",
    "rnx_regex_group_names",
    "rnx_regex_group_index",
    "rnx_regex_captures_spans",
    "rnx_regex_capture_texts",
    "rnx_regex_replace",
    "rnx_regex_split",
];

fn bytes_fns_map<'ctx>(module: &LlModule<'ctx>) -> BTreeMap<Arc<str>, FunctionValue<'ctx>> {
    let mut out = BTreeMap::new();
    for name in BYTES_READS
        .into_iter()
        .chain(BYTES_WRITES)
        .chain(BYTES_SINGLE)
        .chain(FLOAT_FNS)
        .chain(REGEX_FNS)
        .chain(CRYPTO_FNS)
        .chain(ARENA_FNS)
    {
        if let Some(fv) = module.get_function(name) {
            out.insert(Arc::from(name), fv);
        }
    }
    out
}

struct RuntimeSymbols<'a> {
    alloc: FunctionValue<'a>,
    release: FunctionValue<'a>,
    genref_create: FunctionValue<'a>,
    genref_get: FunctionValue<'a>,
    genref_get_borrowed: FunctionValue<'a>,
    genref_invalidate: FunctionValue<'a>,
    tls_load: FunctionValue<'a>,
    tls_store: FunctionValue<'a>,
    retain: FunctionValue<'a>,
    concat: FunctionValue<'a>,
    string_split: FunctionValue<'a>,
    streq: FunctionValue<'a>,
    strcmp: FunctionValue<'a>,
    int_to_str: FunctionValue<'a>,
    uint_to_str: FunctionValue<'a>,
    float_to_str: FunctionValue<'a>,
    float32_to_str: FunctionValue<'a>,
    float32_to_bits: FunctionValue<'a>,
    float32_from_bits: FunctionValue<'a>,
    bool_to_str: FunctionValue<'a>,
    any_to_str: FunctionValue<'a>,
    eq_any_str: FunctionValue<'a>,
    eq_any: FunctionValue<'a>,
    release_str: FunctionValue<'a>,
    array_new: FunctionValue<'a>,
    array_push: FunctionValue<'a>,
    array_get: FunctionValue<'a>,
    array_set: FunctionValue<'a>,
    array_get_unchecked: FunctionValue<'a>,
    array_set_unchecked: FunctionValue<'a>,
    array_len: FunctionValue<'a>,
    string_len: FunctionValue<'a>,
    string_slice: FunctionValue<'a>,
    string_index_of: FunctionValue<'a>,
    string_index_of_from: FunctionValue<'a>,
    string_trim: FunctionValue<'a>,
    string_char_code_at: FunctionValue<'a>,
    string_from_char_code: FunctionValue<'a>,
    array_pop_fn: FunctionValue<'a>,
    any_box: FunctionValue<'a>,
    any_unbox: FunctionValue<'a>,
    any_unbox_heap: FunctionValue<'a>,
    any_retain: FunctionValue<'a>,
    any_release_box: FunctionValue<'a>,
    any_release: FunctionValue<'a>,
    any_release_ptr: FunctionValue<'a>,
    heap_track: FunctionValue<'a>,
    closure_new: FunctionValue<'a>,
    closure_set: FunctionValue<'a>,
    closure_release: FunctionValue<'a>,
    spawn_closure: FunctionValue<'a>,
    join_val: FunctionValue<'a>,
    join_err: FunctionValue<'a>,
    task_val: FunctionValue<'a>,
    task_err: FunctionValue<'a>,
    pool_new: FunctionValue<'a>,
    submit_handle: FunctionValue<'a>,
    submit_closure: FunctionValue<'a>,
    parallel_closure: FunctionValue<'a>,
    fatal_span: FunctionValue<'a>,
    release_array: FunctionValue<'a>,
    thread_spawn: FunctionValue<'a>,
    thread_join: FunctionValue<'a>,
    clock_mono: FunctionValue<'a>,
    clock_wall: FunctionValue<'a>,
    dev_tick: FunctionValue<'a>,
    crypto_random: FunctionValue<'a>,
    prng_seed: FunctionValue<'a>,
    prng_next: FunctionValue<'a>,
    file_open: FunctionValue<'a>,
    file_close: FunctionValue<'a>,
    file_read: FunctionValue<'a>,
    file_read_err: FunctionValue<'a>,
    file_write: FunctionValue<'a>,
    file_flush: FunctionValue<'a>,
    file_seek: FunctionValue<'a>,
    file_tell: FunctionValue<'a>,
    file_lock: FunctionValue<'a>,
    file_unlock: FunctionValue<'a>,
    file_lock_err: FunctionValue<'a>,
    file_from_handle: FunctionValue<'a>,
    io_is_tty: FunctionValue<'a>,
    io_winsize: FunctionValue<'a>,
    io_read_line: FunctionValue<'a>,
    io_set_raw: FunctionValue<'a>,
    io_warn_missing_arg: FunctionValue<'a>,
    uefi_println: FunctionValue<'a>,
    uefi_write: FunctionValue<'a>,
    wasi_println: FunctionValue<'a>,
    wasi_eprintln: FunctionValue<'a>,
    wasi_write: FunctionValue<'a>,
    wasi_ewrite: FunctionValue<'a>,
    path_exists: FunctionValue<'a>,
    path_remove: FunctionValue<'a>,
    fs_exists: FunctionValue<'a>,
    fs_is_file: FunctionValue<'a>,
    fs_is_dir: FunctionValue<'a>,
    fs_stat: FunctionValue<'a>,
    fs_stat_err: FunctionValue<'a>,
    fs_read_dir: FunctionValue<'a>,
    fs_read_dir_err: FunctionValue<'a>,
    fs_glob: FunctionValue<'a>,
    fs_glob_err: FunctionValue<'a>,
    fs_read_link: FunctionValue<'a>,
    fs_read_link_err: FunctionValue<'a>,
    fs_canonicalize: FunctionValue<'a>,
    fs_canonicalize_err: FunctionValue<'a>,
    fs_remove: FunctionValue<'a>,
    fs_remove_err: FunctionValue<'a>,
    fs_remove_all: FunctionValue<'a>,
    fs_remove_all_err: FunctionValue<'a>,
    fs_mkdir_err: FunctionValue<'a>,
    fs_copy_err: FunctionValue<'a>,
    fs_move_err: FunctionValue<'a>,
    fs_rename_err: FunctionValue<'a>,
    fs_truncate_err: FunctionValue<'a>,
    fs_chmod_err: FunctionValue<'a>,
    fs_symlink_err: FunctionValue<'a>,
    fs_fsync_err: FunctionValue<'a>,
    fs_read_text: FunctionValue<'a>,
    fs_read_text_err: FunctionValue<'a>,
    fs_write_text: FunctionValue<'a>,
    fs_write_text_err: FunctionValue<'a>,
    fs_read_bytes: FunctionValue<'a>,
    fs_read_bytes_err: FunctionValue<'a>,
    fs_write_bytes: FunctionValue<'a>,
    fs_write_bytes_err: FunctionValue<'a>,
    fs_mmap: FunctionValue<'a>,
    fs_mmap_err: FunctionValue<'a>,
    fs_mmap_anon: FunctionValue<'a>,
    fs_mmap_anon_err: FunctionValue<'a>,
    fs_mmap_addr: FunctionValue<'a>,
    fs_mmap_len: FunctionValue<'a>,
    fs_mmap_flush: FunctionValue<'a>,
    fs_mmap_close: FunctionValue<'a>,
    test_assert: FunctionValue<'a>,
    test_check: FunctionValue<'a>,
    test_event: FunctionValue<'a>,
    env_count: FunctionValue<'a>,
    env_args_get: FunctionValue<'a>,
    env_get: FunctionValue<'a>,
    env_has: FunctionValue<'a>,
    env_set: FunctionValue<'a>,
    env_cwd: FunctionValue<'a>,
    host_version: FunctionValue<'a>,
    env_exit: FunctionValue<'a>,
    net_connect: FunctionValue<'a>,
    net_take_error: FunctionValue<'a>,
    net_connect_wait: FunctionValue<'a>,
    net_recv_wait: FunctionValue<'a>,
    net_send_wait: FunctionValue<'a>,
    net_recv_get: FunctionValue<'a>,
    net_send_buf: FunctionValue<'a>,
    net_recv_array: FunctionValue<'a>,
    net_error_text: FunctionValue<'a>,
    net_close: FunctionValue<'a>,
    net_listener_bind: FunctionValue<'a>,
    net_listener_bind_reuseport: FunctionValue<'a>,
    net_listener_port: FunctionValue<'a>,
    net_listener_accept_start: FunctionValue<'a>,
    net_listener_accept_wait: FunctionValue<'a>,
    net_listener_close: FunctionValue<'a>,
    tls_connect_start: FunctionValue<'a>,
    tls_handshake_start: FunctionValue<'a>,
    tls_handshake_wait: FunctionValue<'a>,
    tls_recv_wait: FunctionValue<'a>,
    tls_send_wait: FunctionValue<'a>,
    tls_recv_get: FunctionValue<'a>,
    tls_error_text: FunctionValue<'a>,
    tls_close: FunctionValue<'a>,
    proc_pid: FunctionValue<'a>,
    proc_remove_env: FunctionValue<'a>,
    proc_all_env_count: FunctionValue<'a>,
    proc_all_env_get: FunctionValue<'a>,
    proc_chdir: FunctionValue<'a>,
    proc_spawn: FunctionValue<'a>,
    proc_run: FunctionValue<'a>,
    proc_pid_of: FunctionValue<'a>,
    proc_write_stdin: FunctionValue<'a>,
    proc_read_stdout: FunctionValue<'a>,
    proc_read_stderr: FunctionValue<'a>,
    proc_close_stdin: FunctionValue<'a>,
    proc_wait: FunctionValue<'a>,
    proc_try_wait: FunctionValue<'a>,
    proc_kill: FunctionValue<'a>,
    proc_take_stdout: FunctionValue<'a>,
    proc_take_stderr: FunctionValue<'a>,
    proc_exit_code: FunctionValue<'a>,
    proc_forget: FunctionValue<'a>,
    os_platform: FunctionValue<'a>,
    os_arch: FunctionValue<'a>,
    os_hostname: FunctionValue<'a>,
    os_tmpdir: FunctionValue<'a>,
    os_homedir: FunctionValue<'a>,
    os_cpu_count: FunctionValue<'a>,
    os_uptime: FunctionValue<'a>,
    cpu_features: FunctionValue<'a>,
    cpu_has: FunctionValue<'a>,
    hw_register: FunctionValue<'a>,
    hw_register_code: FunctionValue<'a>,
    hw_enable: FunctionValue<'a>,
    hw_disable: FunctionValue<'a>,
    hw_enabled: FunctionValue<'a>,
    hw_end: FunctionValue<'a>,
    port_in: FunctionValue<'a>,
    port_out: FunctionValue<'a>,
    asm_wait: FunctionValue<'a>,
    asm_pause: FunctionValue<'a>,
    asm_barrier: FunctionValue<'a>,
    sysreg_read: FunctionValue<'a>,
    sysreg_write: FunctionValue<'a>,
    msr_read: FunctionValue<'a>,
    msr_write: FunctionValue<'a>,
    cpuid: FunctionValue<'a>,
    rdtsc: FunctionValue<'a>,
    cr3_read: FunctionValue<'a>,
    cr3_write: FunctionValue<'a>,
    invlpg: FunctionValue<'a>,
    dc_cvac: FunctionValue<'a>,
    ic_ivau: FunctionValue<'a>,
    asm_dsb: FunctionValue<'a>,
    asm_dmb: FunctionValue<'a>,
    asm_isb: FunctionValue<'a>,
    map_new: FunctionValue<'a>,
    map_set: FunctionValue<'a>,
    map_get: FunctionValue<'a>,
    map_has: FunctionValue<'a>,
    map_delete: FunctionValue<'a>,
    map_len: FunctionValue<'a>,
    map_clear: FunctionValue<'a>,
    map_keys: FunctionValue<'a>,
    map_values: FunctionValue<'a>,
    gmap_new: FunctionValue<'a>,
    gmap_free: FunctionValue<'a>,
    gmap_set: FunctionValue<'a>,
    gmap_get: FunctionValue<'a>,
    gmap_has: FunctionValue<'a>,
    gmap_delete: FunctionValue<'a>,
    gmap_len: FunctionValue<'a>,
    gmap_clear: FunctionValue<'a>,
    gmap_keys: FunctionValue<'a>,
    gmap_values: FunctionValue<'a>,
    gmap_next_key: FunctionValue<'a>,
    gmap_key_at: FunctionValue<'a>,
    json_parse: FunctionValue<'a>,
    json_parse_err: FunctionValue<'a>,
    json_parse_typed: FunctionValue<'a>,
    json_stringify_into: FunctionValue<'a>,
    json_stringify: FunctionValue<'a>,
    json_unwrap: FunctionValue<'a>,
    dns_lookup_start: FunctionValue<'a>,
    dns_lookup_wait: FunctionValue<'a>,
    dns_lookup_get: FunctionValue<'a>,
    dns_lookup_error: FunctionValue<'a>,
    sync_atomic_get: FunctionValue<'a>,
    black_box: FunctionValue<'a>,
    sync_atomic_set: FunctionValue<'a>,
    sync_atomic_fetch_add: FunctionValue<'a>,
    sync_atomic_cas: FunctionValue<'a>,
    ptr_atomic_load_i64: FunctionValue<'a>,
    ptr_atomic_store_i64: FunctionValue<'a>,
    ptr_atomic_fetch_add_i64: FunctionValue<'a>,
    ptr_atomic_cas_i64: FunctionValue<'a>,
    ptr_atomic_load_i8: FunctionValue<'a>,
    ptr_atomic_store_i8: FunctionValue<'a>,
    ptr_atomic_fetch_add_i8: FunctionValue<'a>,
    ptr_atomic_cas_i8: FunctionValue<'a>,
    array_sync_from_any: FunctionValue<'a>,
    sync_channel_send: FunctionValue<'a>,
    sync_channel_send_str: FunctionValue<'a>,
    sync_channel_send_obj: FunctionValue<'a>,
    sync_channel_send_array: FunctionValue<'a>,
    sync_channel_recv: FunctionValue<'a>,
    sync_channel_try_recv: FunctionValue<'a>,
    sync_channel_len: FunctionValue<'a>,
    fs_pool_depth: FunctionValue<'a>,
    sync_channel_drop: FunctionValue<'a>,
    debug_live: FunctionValue<'a>,
    defer_push: FunctionValue<'a>,
    defer_pop: FunctionValue<'a>,
    defer_len: FunctionValue<'a>,
    any_tag: FunctionValue<'a>,
    obj_class: FunctionValue<'a>,
    error_set: FunctionValue<'a>,
    error_take: FunctionValue<'a>,
    error_class: FunctionValue<'a>,
    error_unbox: FunctionValue<'a>,
    error_str: FunctionValue<'a>,
    error_release: FunctionValue<'a>,
    note_type: FunctionValue<'a>,
    type_name: FunctionValue<'a>,
    typeof_any: FunctionValue<'a>,
    io_pretty: FunctionValue<'a>,
    note_array_kind: FunctionValue<'a>,
    note_fields: FunctionValue<'a>,
    note_enum: FunctionValue<'a>,
    note_namespace: FunctionValue<'a>,
    array_slice: FunctionValue<'a>,
    mutex_lock: FunctionValue<'a>,
    mutex_unlock: FunctionValue<'a>,
    mutex_try_lock: FunctionValue<'a>,
    rwlock_read_lock: FunctionValue<'a>,
    rwlock_read_unlock: FunctionValue<'a>,
    rwlock_write_lock: FunctionValue<'a>,
    rwlock_write_unlock: FunctionValue<'a>,
    rwlock_try_read_lock: FunctionValue<'a>,
    rwlock_try_write_lock: FunctionValue<'a>,
    condvar_wait: FunctionValue<'a>,
    condvar_wait_timeout: FunctionValue<'a>,
    condvar_notify_one: FunctionValue<'a>,
    condvar_notify_all: FunctionValue<'a>,
    barrier_wait: FunctionValue<'a>,
    vec_minnum: FunctionValue<'a>,
    vec_maxnum: FunctionValue<'a>,
    vec_sqrt: FunctionValue<'a>,
    pool_init: FunctionValue<'a>,
    pool_parallel_for: FunctionValue<'a>,
    pool_join: FunctionValue<'a>,
    pool_shutdown: FunctionValue<'a>,
    math_sqrt: FunctionValue<'a>,
    math_sin: FunctionValue<'a>,
    math_cos: FunctionValue<'a>,
    math_tan: FunctionValue<'a>,
    math_atan2: FunctionValue<'a>,
    math_pow: FunctionValue<'a>,
    math_floor: FunctionValue<'a>,
    math_ceil: FunctionValue<'a>,
    math_round: FunctionValue<'a>,
    math_log: FunctionValue<'a>,
}

fn resolve_runtime_symbols<'a>(
    module: &LlModule<'a>,
) -> Result<RuntimeSymbols<'a>, Diagnostic> {
    let runtime_fn = |name: &str| {
        module.get_function(name).ok_or_else(|| {
            Diagnostic::new(
                Code::E108,
                format!("llvm jit: missing runtime symbol `{name}`"),
            )
        })
    };
    let alloc = runtime_fn("rnx_alloc")?;
    let release = runtime_fn("rnx_release")?;
    let genref_create = runtime_fn("rnx_genref_create")?;
    let genref_get = runtime_fn("rnx_genref_get")?;
    let genref_get_borrowed = runtime_fn("rnx_genref_get_borrowed")?;
    let genref_invalidate = runtime_fn("rnx_genref_invalidate")?;
    let tls_load = runtime_fn("__rnx_tls_load")?;
    let tls_store = runtime_fn("__rnx_tls_store")?;
    let retain = runtime_fn("rnx_retain")?;
    let concat = runtime_fn("rnx_string_concat")?;
    let string_split = runtime_fn("rnx_string_split")?;
    let streq = runtime_fn("rnx_string_eq")?;
    let strcmp = runtime_fn("rnx_string_cmp")?;
    let int_to_str = runtime_fn("rnx_int_to_str")?;
    let uint_to_str = runtime_fn("rnx_uint_to_str")?;
    let float_to_str = runtime_fn("rnx_float_to_str")?;
    let float32_to_str = runtime_fn("rnx_float32_to_str")?;
    let float32_to_bits = runtime_fn("rnx_float32_to_bits")?;
    let float32_from_bits = runtime_fn("rnx_float32_from_bits")?;
    let bool_to_str = runtime_fn("rnx_bool_to_str")?;
    let any_to_str = runtime_fn("rnx_any_to_str")?;
    let eq_any_str = runtime_fn("rnx_eq_any_str")?;
    let eq_any = runtime_fn("rnx_eq_any")?;
    let release_str = runtime_fn("rnx_release_str")?;
    let array_new = runtime_fn("rnx_array_new")?;
    let array_push = runtime_fn("rnx_array_push")?;
    let array_get = runtime_fn("rnx_array_get")?;
    let array_set = runtime_fn("rnx_array_set")?;
    let array_get_unchecked = runtime_fn("rnx_array_get_unchecked")?;
    let array_set_unchecked = runtime_fn("rnx_array_set_unchecked")?;
    let array_len = runtime_fn("rnx_array_len")?;
    let string_len = runtime_fn("rnx_string_len")?;
    let string_slice = runtime_fn("rnx_string_slice")?;
    let string_index_of = runtime_fn("rnx_string_index_of")?;
    let string_index_of_from = runtime_fn("rnx_string_index_of_from")?;
    let string_trim = runtime_fn("rnx_string_trim")?;
    let string_char_code_at = runtime_fn("rnx_string_char_code_at")?;
    let string_from_char_code = runtime_fn("rnx_string_from_char_code")?;
    let array_pop_fn = runtime_fn("rnx_array_pop")?;
    let any_box = runtime_fn("rnx_any_box")?;
    let any_unbox = runtime_fn("rnx_any_unbox")?;
    let any_unbox_heap = runtime_fn("rnx_any_unbox_heap")?;
    let any_retain = runtime_fn("rnx_any_retain")?;
    let any_release_box = runtime_fn("rnx_any_release_box")?;
    let any_release = runtime_fn("rnx_any_release")?;
    let any_release_ptr = runtime_fn("rnx_any_release_ptr")?;
    let heap_track = runtime_fn("rnx_heap_track")?;
    let closure_new = runtime_fn("rnx_closure_new")?;
    let closure_set = runtime_fn("rnx_closure_set")?;
    let closure_release = runtime_fn("rnx_closure_release")?;
    let spawn_closure = runtime_fn("rnx_thread_spawn_closure")?;
    let join_val = runtime_fn("rnx_thread_join_val")?;
    let join_err = runtime_fn("rnx_thread_join_err")?;
    let task_val = runtime_fn("rnx_task_await_val")?;
    let task_err = runtime_fn("rnx_task_await_err")?;
    let pool_new = runtime_fn("rnx_pool_new")?;
    let submit_handle = runtime_fn("rnx_thread_pool_submit_handle")?;
    let submit_closure = runtime_fn("rnx_thread_pool_submit_closure")?;
    let parallel_closure = runtime_fn("rnx_thread_pool_parallel_closure")?;
    let fatal_span = runtime_fn("rnx_fatal_span")?;
    let release_array = runtime_fn("rnx_release_array")?;
    let thread_spawn = runtime_fn("rnx_thread_spawn")?;
    let thread_join = runtime_fn("rnx_thread_join")?;
    let clock_mono = runtime_fn("rnx_clock_monotonic_nanos")?;
    let clock_wall = runtime_fn("rnx_clock_wall_ms")?;
    let dev_tick = runtime_fn("rnx_dev_tick")?;
    let crypto_random = runtime_fn("rnx_crypto_random_u64")?;
    let prng_seed = runtime_fn("rnx_prng_seed")?;
    let prng_next = runtime_fn("rnx_prng_next")?;
    let file_open = runtime_fn("rnx_file_open")?;
    let file_close = runtime_fn("rnx_file_close")?;
    let file_read = runtime_fn("rnx_file_read_text")?;
    let file_read_err = runtime_fn("rnx_file_read_text_err")?;
    let file_write = runtime_fn("rnx_file_write_text")?;
    let file_flush = runtime_fn("rnx_file_flush")?;
    let file_seek = runtime_fn("rnx_file_seek")?;
    let file_tell = runtime_fn("rnx_file_tell")?;
    let file_lock = runtime_fn("rnx_file_lock")?;
    let file_unlock = runtime_fn("rnx_file_unlock")?;
    let file_lock_err = runtime_fn("rnx_file_lock_err")?;
    let file_from_handle = runtime_fn("rnx_file_from_handle")?;
    let io_is_tty = runtime_fn("rnx_io_is_tty")?;
    let io_winsize = runtime_fn("rnx_io_winsize")?;
    let io_read_line = runtime_fn("rnx_io_read_line")?;
    let io_set_raw = runtime_fn("rnx_io_set_raw")?;
    let io_warn_missing_arg = runtime_fn("rnx_io_warn_missing_arg")?;
    let uefi_println = runtime_fn("rnx_uefi_println")?;
    let uefi_write = runtime_fn("rnx_uefi_write")?;
    let wasi_println = runtime_fn("rnx_wasi_println")?;
    let wasi_eprintln = runtime_fn("rnx_wasi_eprintln")?;
    let wasi_write = runtime_fn("rnx_wasi_write")?;
    let wasi_ewrite = runtime_fn("rnx_wasi_ewrite")?;
    let path_exists = runtime_fn("rnx_path_exists")?;
    let path_remove = runtime_fn("rnx_path_remove")?;
    let fs_exists = runtime_fn("rnx_fs_exists")?;
    let fs_is_file = runtime_fn("rnx_fs_is_file")?;
    let fs_is_dir = runtime_fn("rnx_fs_is_dir")?;
    let fs_stat = runtime_fn("rnx_fs_stat")?;
    let fs_stat_err = runtime_fn("rnx_fs_stat_err")?;
    let fs_read_dir = runtime_fn("rnx_fs_read_dir")?;
    let fs_read_dir_err = runtime_fn("rnx_fs_read_dir_err")?;
    let fs_glob = runtime_fn("rnx_fs_glob")?;
    let fs_glob_err = runtime_fn("rnx_fs_glob_err")?;
    let fs_read_link = runtime_fn("rnx_fs_read_link")?;
    let fs_read_link_err = runtime_fn("rnx_fs_read_link_err")?;
    let fs_canonicalize = runtime_fn("rnx_fs_canonicalize")?;
    let fs_canonicalize_err = runtime_fn("rnx_fs_canonicalize_err")?;
    let fs_remove = runtime_fn("rnx_fs_remove")?;
    let fs_remove_err = runtime_fn("rnx_fs_remove_err")?;
    let fs_remove_all = runtime_fn("rnx_fs_remove_all")?;
    let fs_remove_all_err = runtime_fn("rnx_fs_remove_all_err")?;
    let fs_mkdir_err = runtime_fn("rnx_fs_mkdir_err")?;
    let fs_copy_err = runtime_fn("rnx_fs_copy_err")?;
    let fs_move_err = runtime_fn("rnx_fs_move_err")?;
    let fs_rename_err = runtime_fn("rnx_fs_rename_err")?;
    let fs_truncate_err = runtime_fn("rnx_fs_truncate_err")?;
    let fs_chmod_err = runtime_fn("rnx_fs_chmod_err")?;
    let fs_symlink_err = runtime_fn("rnx_fs_symlink_err")?;
    let fs_fsync_err = runtime_fn("rnx_fs_fsync_err")?;
    let fs_read_text = runtime_fn("rnx_fs_read_text")?;
    let fs_read_text_err = runtime_fn("rnx_fs_read_text_err")?;
    let fs_write_text = runtime_fn("rnx_fs_write_text")?;
    let fs_write_text_err = runtime_fn("rnx_fs_write_text_err")?;
    let fs_read_bytes = runtime_fn("rnx_fs_read_bytes")?;
    let fs_read_bytes_err = runtime_fn("rnx_fs_read_bytes_err")?;
    let fs_write_bytes = runtime_fn("rnx_fs_write_bytes")?;
    let fs_write_bytes_err = runtime_fn("rnx_fs_write_bytes_err")?;
    let fs_mmap = runtime_fn("rnx_fs_mmap")?;
    let fs_mmap_err = runtime_fn("rnx_fs_mmap_err")?;
    let fs_mmap_anon = runtime_fn("rnx_fs_mmap_anon")?;
    let fs_mmap_anon_err = runtime_fn("rnx_fs_mmap_anon_err")?;
    let fs_mmap_addr = runtime_fn("rnx_fs_mmap_addr")?;
    let fs_mmap_len = runtime_fn("rnx_fs_mmap_len")?;
    let fs_mmap_flush = runtime_fn("rnx_fs_mmap_flush")?;
    let fs_mmap_close = runtime_fn("rnx_fs_mmap_close")?;
    let test_assert = runtime_fn("rnx_assert")?;
    let test_check = runtime_fn("rnx_test_check")?;
    let test_event = runtime_fn("rnx_test_event")?;
    let env_count = runtime_fn("rnx_env_args_count")?;
    let env_args_get = runtime_fn("rnx_env_args_get")?;
    let env_get = runtime_fn("rnx_env_get")?;
    let env_has = runtime_fn("rnx_env_has")?;
    let env_set = runtime_fn("rnx_env_set")?;
    let env_cwd = runtime_fn("rnx_env_cwd")?;
    let host_version = runtime_fn("rnx_host_version")?;
    let env_exit = runtime_fn("rnx_env_exit")?;
    let net_connect = runtime_fn("rnx_net_connect_start")?;
    let net_take_error = runtime_fn("rnx_net_take_error")?;
    let net_connect_wait = runtime_fn("rnx_net_connect_wait")?;
    let net_recv_wait = runtime_fn("rnx_net_recv_or_wait")?;
    let net_send_wait = runtime_fn("rnx_net_send_or_wait")?;
    let net_recv_get = runtime_fn("rnx_net_recv_get")?;
    let net_send_buf = runtime_fn("rnx_net_send_buf")?;
    let net_recv_array = runtime_fn("rnx_net_recv_array")?;
    let net_error_text = runtime_fn("rnx_net_error_text")?;
    let net_close = runtime_fn("rnx_net_close")?;
    let net_listener_bind = runtime_fn("rnx_net_listener_bind")?;
    let net_listener_bind_reuseport = runtime_fn("rnx_net_listener_bind_reuseport")?;
    let net_listener_port = runtime_fn("rnx_net_listener_port")?;
    let net_listener_accept_start = runtime_fn("rnx_net_listener_accept_start")?;
    let net_listener_accept_wait = runtime_fn("rnx_net_listener_accept_wait")?;
    let net_listener_close = runtime_fn("rnx_net_listener_close")?;
    let tls_connect_start = runtime_fn("rnx_tls_connect_start")?;
    let tls_handshake_start = runtime_fn("rnx_tls_handshake_start")?;
    let tls_handshake_wait = runtime_fn("rnx_tls_handshake_wait")?;
    let tls_recv_wait = runtime_fn("rnx_tls_recv_or_wait")?;
    let tls_send_wait = runtime_fn("rnx_tls_send_or_wait")?;
    let tls_recv_get = runtime_fn("rnx_tls_recv_get")?;
    let tls_error_text = runtime_fn("rnx_tls_error_text")?;
    let tls_close = runtime_fn("rnx_tls_close")?;
    let proc_pid = runtime_fn("rnx_process_pid")?;
    let proc_remove_env = runtime_fn("rnx_process_remove_env")?;
    let proc_all_env_count = runtime_fn("rnx_process_all_env_count")?;
    let proc_all_env_get = runtime_fn("rnx_process_all_env_get")?;
    let proc_chdir = runtime_fn("rnx_process_chdir")?;
    let proc_spawn = runtime_fn("rnx_process_spawn")?;
    let proc_run = runtime_fn("rnx_process_run")?;
    let proc_pid_of = runtime_fn("rnx_process_pid_of")?;
    let proc_write_stdin = runtime_fn("rnx_process_write_stdin")?;
    let proc_read_stdout = runtime_fn("rnx_process_read_stdout")?;
    let proc_read_stderr = runtime_fn("rnx_process_read_stderr")?;
    let proc_close_stdin = runtime_fn("rnx_process_close_stdin")?;
    let proc_wait = runtime_fn("rnx_process_wait")?;
    let proc_try_wait = runtime_fn("rnx_process_try_wait")?;
    let proc_kill = runtime_fn("rnx_process_kill")?;
    let proc_take_stdout = runtime_fn("rnx_process_take_stdout")?;
    let proc_take_stderr = runtime_fn("rnx_process_take_stderr")?;
    let proc_exit_code = runtime_fn("rnx_process_exit_code")?;
    let proc_forget = runtime_fn("rnx_process_forget")?;
    let os_platform = runtime_fn("rnx_os_platform")?;
    let os_arch = runtime_fn("rnx_os_arch")?;
    let os_hostname = runtime_fn("rnx_os_hostname")?;
    let os_tmpdir = runtime_fn("rnx_os_tmpdir")?;
    let os_homedir = runtime_fn("rnx_os_homedir")?;
    let os_cpu_count = runtime_fn("rnx_os_cpu_count")?;
    let os_uptime = runtime_fn("rnx_os_uptime")?;
    let cpu_features = runtime_fn("rnx_cpu_features")?;
    let cpu_has = runtime_fn("rnx_cpu_has")?;
    let hw_register = runtime_fn("__rnx_hw_register")?;
    let hw_register_code = runtime_fn("__rnx_hw_register_code")?;
    let hw_enable = runtime_fn("__rnx_hw_enable")?;
    let hw_disable = runtime_fn("__rnx_hw_disable")?;
    let hw_enabled = runtime_fn("__rnx_hw_enabled")?;
    let hw_end = runtime_fn("__rnx_hw_end")?;
    let port_in = runtime_fn("__rnx_port_in")?;
    let port_out = runtime_fn("__rnx_port_out")?;
    let asm_wait = runtime_fn("__rnx_asm_wait")?;
    let asm_pause = runtime_fn("__rnx_asm_pause")?;
    let asm_barrier = runtime_fn("__rnx_asm_barrier")?;
    let sysreg_read = runtime_fn("__rnx_sysreg_read")?;
    let sysreg_write = runtime_fn("__rnx_sysreg_write")?;
    let msr_read = runtime_fn("__rnx_msr_read")?;
    let msr_write = runtime_fn("__rnx_msr_write")?;
    let cpuid = runtime_fn("__rnx_cpuid")?;
    let rdtsc = runtime_fn("__rnx_rdtsc")?;
    let cr3_read = runtime_fn("__rnx_cr3_read")?;
    let cr3_write = runtime_fn("__rnx_cr3_write")?;
    let invlpg = runtime_fn("__rnx_invlpg")?;
    let dc_cvac = runtime_fn("__rnx_dc_cvac")?;
    let ic_ivau = runtime_fn("__rnx_ic_ivau")?;
    let asm_dsb = runtime_fn("__rnx_asm_dsb")?;
    let asm_dmb = runtime_fn("__rnx_asm_dmb")?;
    let asm_isb = runtime_fn("__rnx_asm_isb")?;
    let map_new = runtime_fn("rnx_map_new")?;
    let map_set = runtime_fn("rnx_map_set")?;
    let map_get = runtime_fn("rnx_map_get")?;
    let map_has = runtime_fn("rnx_map_has")?;
    let map_delete = runtime_fn("rnx_map_delete")?;
    let map_len = runtime_fn("rnx_map_len")?;
    let map_clear = runtime_fn("rnx_map_clear")?;
    let map_keys = runtime_fn("rnx_map_keys")?;
    let map_values = runtime_fn("rnx_map_values")?;
    let gmap_new = runtime_fn("rnx_gmap_new")?;
    let gmap_free = runtime_fn("rnx_gmap_free")?;
    let gmap_set = runtime_fn("rnx_gmap_set")?;
    let gmap_get = runtime_fn("rnx_gmap_get")?;
    let gmap_has = runtime_fn("rnx_gmap_has")?;
    let gmap_delete = runtime_fn("rnx_gmap_delete")?;
    let gmap_len = runtime_fn("rnx_gmap_len")?;
    let gmap_clear = runtime_fn("rnx_gmap_clear")?;
    let gmap_keys = runtime_fn("rnx_gmap_keys")?;
    let gmap_values = runtime_fn("rnx_gmap_values")?;
    let gmap_next_key = runtime_fn("rnx_gmap_next_key")?;
    let gmap_key_at = runtime_fn("rnx_gmap_key_at")?;
    let json_parse = runtime_fn("rnx_json_parse")?;
    let json_parse_err = runtime_fn("rnx_json_parse_err")?;
    let json_parse_typed = runtime_fn("rnx_json_parse_typed")?;
    let json_stringify_into = runtime_fn("rnx_json_stringify_into")?;
    let json_stringify = runtime_fn("rnx_json_stringify")?;
    let json_unwrap = runtime_fn("rnx_json_unwrap")?;
    let dns_lookup_start = runtime_fn("rnx_dns_lookup_start")?;
    let dns_lookup_wait = runtime_fn("rnx_dns_lookup_wait")?;
    let dns_lookup_get = runtime_fn("rnx_dns_lookup_get")?;
    let dns_lookup_error = runtime_fn("rnx_dns_lookup_error")?;
    let sync_atomic_get = runtime_fn("rnx_sync_atomic_get")?;
    let black_box = runtime_fn("rnx_black_box_i64")?;
    let sync_atomic_set = runtime_fn("rnx_sync_atomic_set")?;
    let sync_atomic_fetch_add = runtime_fn("rnx_sync_atomic_fetch_add")?;
    let sync_atomic_cas = runtime_fn("rnx_sync_atomic_cas")?;
    let ptr_atomic_load_i64 = runtime_fn("rnx_ptr_atomic_load_i64")?;
    let ptr_atomic_store_i64 = runtime_fn("rnx_ptr_atomic_store_i64")?;
    let ptr_atomic_fetch_add_i64 = runtime_fn("rnx_ptr_atomic_fetch_add_i64")?;
    let ptr_atomic_cas_i64 = runtime_fn("rnx_ptr_atomic_cas_i64")?;
    let ptr_atomic_load_i8 = runtime_fn("rnx_ptr_atomic_load_i8")?;
    let ptr_atomic_store_i8 = runtime_fn("rnx_ptr_atomic_store_i8")?;
    let ptr_atomic_fetch_add_i8 = runtime_fn("rnx_ptr_atomic_fetch_add_i8")?;
    let ptr_atomic_cas_i8 = runtime_fn("rnx_ptr_atomic_cas_i8")?;
    let array_sync_from_any = runtime_fn("rnx_array_sync_from_any")?;
    let sync_channel_send = runtime_fn("rnx_sync_channel_send")?;
    let sync_channel_send_str = runtime_fn("rnx_sync_channel_send_str")?;
    let sync_channel_send_obj = runtime_fn("rnx_sync_channel_send_obj")?;
    let sync_channel_send_array = runtime_fn("rnx_sync_channel_send_array")?;
    let sync_channel_recv = runtime_fn("rnx_sync_channel_recv")?;
    let sync_channel_try_recv = runtime_fn("rnx_sync_channel_try_recv")?;
    let sync_channel_len = runtime_fn("rnx_sync_channel_len")?;
    let fs_pool_depth = runtime_fn("rnx_fs_pool_depth")?;
    let sync_channel_drop = runtime_fn("rnx_sync_channel_drop")?;
    let debug_live = runtime_fn("rnx_debug_live_count")?;
    let defer_push = runtime_fn("rnx_defer_push")?;
    let defer_pop = runtime_fn("rnx_defer_pop")?;
    let defer_len = runtime_fn("rnx_defer_len")?;
    let any_tag = runtime_fn("rnx_any_tag")?;
    let obj_class = runtime_fn("rnx_obj_class")?;
    let error_set = runtime_fn("rnx_error_set")?;
    let error_take = runtime_fn("rnx_error_take")?;
    let error_class = runtime_fn("rnx_error_class")?;
    let error_unbox = runtime_fn("rnx_error_unbox")?;
    let error_str = runtime_fn("rnx_error_str")?;
    let error_release = runtime_fn("rnx_error_release")?;
    let note_type = runtime_fn("rnx_note_type")?;
    let type_name = runtime_fn("rnx_type_name")?;
    let typeof_any = runtime_fn("rnx_typeof_any")?;
    let io_pretty = runtime_fn("rnx_io_pretty")?;
    let note_array_kind = runtime_fn("rnx_note_array_kind")?;
    let note_fields = runtime_fn("rnx_note_fields")?;
    let note_enum = runtime_fn("rnx_note_enum")?;
    let note_namespace = runtime_fn("rnx_note_namespace")?;
    let array_slice = runtime_fn("rnx_array_slice")?;
    let mutex_lock = runtime_fn("rnx_mutex_lock")?;
    let mutex_unlock = runtime_fn("rnx_mutex_unlock")?;
    let mutex_try_lock = runtime_fn("rnx_mutex_try_lock")?;
    let rwlock_read_lock = runtime_fn("rnx_rwlock_read_lock")?;
    let rwlock_read_unlock = runtime_fn("rnx_rwlock_read_unlock")?;
    let rwlock_write_lock = runtime_fn("rnx_rwlock_write_lock")?;
    let rwlock_write_unlock = runtime_fn("rnx_rwlock_write_unlock")?;
    let rwlock_try_read_lock = runtime_fn("rnx_rwlock_try_read_lock")?;
    let rwlock_try_write_lock = runtime_fn("rnx_rwlock_try_write_lock")?;
    let condvar_wait = runtime_fn("rnx_condvar_wait")?;
    let condvar_wait_timeout = runtime_fn("rnx_condvar_wait_timeout")?;
    let condvar_notify_one = runtime_fn("rnx_condvar_notify_one")?;
    let condvar_notify_all = runtime_fn("rnx_condvar_notify_all")?;
    let barrier_wait = runtime_fn("rnx_barrier_wait")?;
    let vec_minnum = runtime_fn("llvm.minnum.v4f32")?;
    let vec_maxnum = runtime_fn("llvm.maxnum.v4f32")?;
    let vec_sqrt = runtime_fn("llvm.sqrt.v4f32")?;
    let pool_init = runtime_fn("rnx_thread_pool_init")?;
    let pool_parallel_for = runtime_fn("rnx_thread_pool_parallel_for")?;
    let pool_join = runtime_fn("rnx_thread_pool_join")?;
    let pool_shutdown = runtime_fn("rnx_thread_pool_shutdown")?;
    let math_sqrt = runtime_fn("rnx_math_sqrt")?;
    let math_sin = runtime_fn("rnx_math_sin")?;
    let math_cos = runtime_fn("rnx_math_cos")?;
    let math_tan = runtime_fn("rnx_math_tan")?;
    let math_atan2 = runtime_fn("rnx_math_atan2")?;
    let math_pow = runtime_fn("rnx_math_pow")?;
    let math_floor = runtime_fn("rnx_math_floor")?;
    let math_ceil = runtime_fn("rnx_math_ceil")?;
    let math_round = runtime_fn("rnx_math_round")?;
    let math_log = runtime_fn("rnx_math_log")?;

    Ok(RuntimeSymbols {
        alloc,
        release,
        genref_create,
        genref_get,
        genref_get_borrowed,
        genref_invalidate,
        tls_load,
        tls_store,
        retain,
        concat,
        string_split,
        streq,
        strcmp,
        int_to_str,
        uint_to_str,
        float_to_str,
        float32_to_str,
        float32_to_bits,
        float32_from_bits,
        bool_to_str,
        any_to_str,
        eq_any_str,
        eq_any,
        release_str,
        array_new,
        array_push,
        array_get,
        array_set,
        array_get_unchecked,
        array_set_unchecked,
        array_len,
        string_len,
        string_slice,
        string_index_of,
        string_index_of_from,
        string_trim,
        string_char_code_at,
        string_from_char_code,
        array_pop_fn,
        any_box,
        any_unbox,
        any_unbox_heap,
        any_retain,
        any_release_box,
        any_release,
        any_release_ptr,
        heap_track,
        closure_new,
        closure_set,
        closure_release,
        spawn_closure,
        join_val,
        join_err,
        task_val,
        task_err,
        pool_new,
        submit_handle,
        submit_closure,
        parallel_closure,
        fatal_span,
        release_array,
        thread_spawn,
        thread_join,
        clock_mono,
        clock_wall,
        dev_tick,
        crypto_random,
        prng_seed,
        prng_next,
        file_open,
        file_close,
        file_read,
        file_read_err,
        file_write,
        file_flush,
        file_seek,
        file_tell,
        file_lock,
        file_unlock,
        file_lock_err,
        file_from_handle,
        io_is_tty,
        io_winsize,
        io_read_line,
        io_set_raw,
        io_warn_missing_arg,
        uefi_println,
        uefi_write,
        wasi_println,
        wasi_eprintln,
        wasi_write,
        wasi_ewrite,
        path_exists,
        path_remove,
        fs_exists,
        fs_is_file,
        fs_is_dir,
        fs_stat,
        fs_stat_err,
        fs_read_dir,
        fs_read_dir_err,
        fs_glob,
        fs_glob_err,
        fs_read_link,
        fs_read_link_err,
        fs_canonicalize,
        fs_canonicalize_err,
        fs_remove,
        fs_remove_err,
        fs_remove_all,
        fs_remove_all_err,
        fs_mkdir_err,
        fs_copy_err,
        fs_move_err,
        fs_rename_err,
        fs_truncate_err,
        fs_chmod_err,
        fs_symlink_err,
        fs_fsync_err,
        fs_read_text,
        fs_read_text_err,
        fs_write_text,
        fs_write_text_err,
        fs_read_bytes,
        fs_read_bytes_err,
        fs_write_bytes,
        fs_write_bytes_err,
        fs_mmap,
        fs_mmap_err,
        fs_mmap_anon,
        fs_mmap_anon_err,
        fs_mmap_addr,
        fs_mmap_len,
        fs_mmap_flush,
        fs_mmap_close,
        test_assert,
        test_check,
        test_event,
        env_count,
        env_args_get,
        env_get,
        env_has,
        env_set,
        env_cwd,
        host_version,
        env_exit,
        net_connect,
        net_take_error,
        net_connect_wait,
        net_recv_wait,
        net_send_wait,
        net_recv_get,
        net_send_buf,
        net_recv_array,
        net_error_text,
        net_close,
        net_listener_bind,
        net_listener_bind_reuseport,
        net_listener_port,
        net_listener_accept_start,
        net_listener_accept_wait,
        net_listener_close,
        tls_connect_start,
        tls_handshake_start,
        tls_handshake_wait,
        tls_recv_wait,
        tls_send_wait,
        tls_recv_get,
        tls_error_text,
        tls_close,
        proc_pid,
        proc_remove_env,
        proc_all_env_count,
        proc_all_env_get,
        proc_chdir,
        proc_spawn,
        proc_run,
        proc_pid_of,
        proc_write_stdin,
        proc_read_stdout,
        proc_read_stderr,
        proc_close_stdin,
        proc_wait,
        proc_try_wait,
        proc_kill,
        proc_take_stdout,
        proc_take_stderr,
        proc_exit_code,
        proc_forget,
        os_platform,
        os_arch,
        os_hostname,
        os_tmpdir,
        os_homedir,
        os_cpu_count,
        os_uptime,
        cpu_features,
        cpu_has,
        hw_register,
        hw_register_code,
        hw_enable,
        hw_disable,
        hw_enabled,
        hw_end,
        port_in,
        port_out,
        asm_wait,
        asm_pause,
        asm_barrier,
        sysreg_read,
        sysreg_write,
        msr_read,
        msr_write,
        cpuid,
        rdtsc,
        cr3_read,
        cr3_write,
        invlpg,
        dc_cvac,
        ic_ivau,
        asm_dsb,
        asm_dmb,
        asm_isb,
        map_new,
        map_set,
        map_get,
        map_has,
        map_delete,
        map_len,
        map_clear,
        map_keys,
        map_values,
        gmap_new,
        gmap_free,
        gmap_set,
        gmap_get,
        gmap_has,
        gmap_delete,
        gmap_len,
        gmap_clear,
        gmap_keys,
        gmap_values,
        gmap_next_key,
        gmap_key_at,
        json_parse,
        json_parse_err,
        json_parse_typed,
        json_stringify_into,
        json_stringify,
        json_unwrap,
        dns_lookup_start,
        dns_lookup_wait,
        dns_lookup_get,
        dns_lookup_error,
        sync_atomic_get,
        black_box,
        sync_atomic_set,
        sync_atomic_fetch_add,
        sync_atomic_cas,
        ptr_atomic_load_i64,
        ptr_atomic_store_i64,
        ptr_atomic_fetch_add_i64,
        ptr_atomic_cas_i64,
        ptr_atomic_load_i8,
        ptr_atomic_store_i8,
        ptr_atomic_fetch_add_i8,
        ptr_atomic_cas_i8,
        array_sync_from_any,
        sync_channel_send,
        sync_channel_send_str,
        sync_channel_send_obj,
        sync_channel_send_array,
        sync_channel_recv,
        sync_channel_try_recv,
        sync_channel_len,
        fs_pool_depth,
        sync_channel_drop,
        debug_live,
        defer_push,
        defer_pop,
        defer_len,
        any_tag,
        obj_class,
        error_set,
        error_take,
        error_class,
        error_unbox,
        error_str,
        error_release,
        note_type,
        type_name,
        typeof_any,
        io_pretty,
        note_array_kind,
        note_fields,
        note_enum,
        note_namespace,
        array_slice,
        mutex_lock,
        mutex_unlock,
        mutex_try_lock,
        rwlock_read_lock,
        rwlock_read_unlock,
        rwlock_write_lock,
        rwlock_write_unlock,
        rwlock_try_read_lock,
        rwlock_try_write_lock,
        condvar_wait,
        condvar_wait_timeout,
        condvar_notify_one,
        condvar_notify_all,
        barrier_wait,
        vec_minnum,
        vec_maxnum,
        vec_sqrt,
        pool_init,
        pool_parallel_for,
        pool_join,
        pool_shutdown,
        math_sqrt,
        math_sin,
        math_cos,
        math_tan,
        math_atan2,
        math_pow,
        math_floor,
        math_ceil,
        math_round,
        math_log,
    })
}

#[derive(Clone, Copy)]
enum DtorAdapterKind {
    Product,
    PtrVoid,
    AnyVoid,
}

fn emit_dtor_adapters<'ctx>(
    context: &'ctx Context,
    module: &LlModule<'ctx>,
    lir: &Module,
    funcs: &BTreeMap<Arc<str>, FunctionValue<'ctx>>,
    _define: Option<&BTreeSet<usize>>,
) -> Result<Arc<BTreeMap<Arc<str>, FunctionValue<'ctx>>>, Diagnostic> {
    let err = |e: inkwell::builder::BuilderError| {
        Diagnostic::new(Code::E108, format!("llvm dtor adapter: {e}"))
    };
    let mut adapters: BTreeMap<Arc<str>, FunctionValue<'ctx>> = BTreeMap::new();
    if sysroot::target::active_target_ref().arch != sysroot::target::Arch::Wasm32 {
        return Ok(Arc::new(adapters));
    }
    let mut targets: BTreeMap<Arc<str>, (String, FunctionValue<'ctx>, DtorAdapterKind)> =
        BTreeMap::new();
    let add_product =
        |fid: usize,
         targets: &mut BTreeMap<Arc<str>, (String, FunctionValue<'ctx>, DtorAdapterKind)>| {
            let Some(f) = lir.functions.get(fid) else {
                return;
            };
            let Some(fv) = funcs.get(&f.name).copied() else {
                return;
            };
            targets.insert(
                Arc::clone(&f.name),
                (
                    format!("__rnx_dtor_adapter_f{fid}"),
                    fv,
                    DtorAdapterKind::Product,
                ),
            );
        };
    for fid in lir.array_dtors.values() {
        add_product(*fid, &mut targets);
    }
    for c in &lir.classes {
        if let Some(fid) = c.dtor {
            add_product(fid, &mut targets);
        }
    }
    for e in &lir.enums {
        if let Some(fid) = e.dtor {
            add_product(fid, &mut targets);
        }
    }
    for (name, kind) in [
        ("rnx_release_str", DtorAdapterKind::PtrVoid),
        ("rnx_closure_release", DtorAdapterKind::PtrVoid),
        ("rnx_any_release", DtorAdapterKind::AnyVoid),
    ] {
        let fv = module.get_function(name).ok_or_else(|| {
            Diagnostic::new(Code::E108, format!("llvm dtor adapter: missing `{name}`"))
        })?;
        targets.insert(
            Arc::from(name),
            (format!("__rnx_dtor_adapter_{name}"), fv, kind),
        );
    }
    let i64t = context.i64_type();
    let ptr_t = context.ptr_type(inkwell::AddressSpace::default());
    let adapter_ty = i64t.fn_type(&[i64t.into()], false);
    for (key, (adapter_name, callee, kind)) in targets {
        let adapter = module.add_function(&adapter_name, adapter_ty, None);
        adapter
            .as_global_value()
            .set_linkage(inkwell::module::Linkage::Internal);
        adapters.insert(key, adapter);
        let tb = context.create_builder();
        let entry = context.append_basic_block(adapter, "entry");
        tb.position_at_end(entry);
        let param = adapter
            .get_nth_param(0)
            .ok_or_else(|| Diagnostic::new(Code::E108, "llvm dtor adapter: missing param"))?
            .into_int_value();
        match kind {
            DtorAdapterKind::Product => {
                let site = tb.build_call(callee, &[param.into()], "res").map_err(err)?;
                let res = match site.try_as_basic_value() {
                    ValueKind::Basic(v) => v.into_int_value(),
                    ValueKind::Instruction(_) => {
                        return Err(Diagnostic::new(
                            Code::E108,
                            "llvm dtor adapter: product dtor returned void",
                        ));
                    }
                };
                tb.build_return(Some(&res)).map_err(err)?;
            }
            DtorAdapterKind::PtrVoid => {
                let trunc = tb
                    .build_int_truncate(param, context.i32_type(), "ptr")
                    .map_err(err)?;
                let p = tb.build_int_to_ptr(trunc, ptr_t, "").map_err(err)?;
                tb.build_call(callee, &[p.into()], "").map_err(err)?;
                tb.build_return(Some(&i64t.const_zero())).map_err(err)?;
            }
            DtorAdapterKind::AnyVoid => {
                tb.build_call(callee, &[param.into()], "").map_err(err)?;
                tb.build_return(Some(&i64t.const_zero())).map_err(err)?;
            }
        }
    }
    Ok(Arc::new(adapters))
}

fn emit_closure_dispatch<'ctx>(
    context: &'ctx Context,
    module: &LlModule<'ctx>,
    lir: &Module,
    funcs: &BTreeMap<Arc<str>, FunctionValue<'ctx>>,
    define: Option<&BTreeSet<usize>>,
) -> Result<(), Diagnostic> {
    let err = |e: inkwell::builder::BuilderError| {
        Diagnostic::new(Code::E108, format!("llvm closure dispatch: {e}"))
    };
    let n = lir.functions.len();
    if n == 0 {
        return Ok(());
    }
    let mut ncaps: Vec<usize> = vec![usize::MAX; n];
    for f in &lir.functions {
        for b in &f.blocks {
            for ins in &b.instrs {
                if let Instr::ClosureNew { func, captures, .. } = ins
                    && *func < n
                {
                    ncaps[*func] = captures.len();
                }
            }
        }
    }
    let mut any_closure = false;
    let mut missing = 0usize;
    for (i, f) in lir.functions.iter().enumerate() {
        if !f.is_closure {
            continue;
        }
        any_closure = true;
        if ncaps[i] == usize::MAX {
            missing += 1;
            continue;
        }
        if ncaps[i] > f.params.len() {
            return Ok(());
        }
        if matches!(f.ret, LirType::Vec4f | LirType::Vec4i | LirType::Tuple(_)) {
            return Ok(());
        }
        if f.params.iter().any(|t| matches!(t, LirType::Vec4f | LirType::Vec4i | LirType::Tuple(_))) {
            return Ok(());
        }
    }
    if std::env::var_os("RNX_TRACE_CLOSURE").is_some() {
        eprintln!("closure dispatch closures missing_creation={missing}");
    }
    if !any_closure {
        return Ok(());
    }
    let i64t = context.i64_type();
    let ptr_t = context.ptr_type(inkwell::AddressSpace::default());
    let genref_fn = module.get_function("rnx_genref_get_borrowed").ok_or_else(|| {
        Diagnostic::new(Code::E108, "llvm closure dispatch: missing rnx_genref_get_borrowed")
    })?;
    let mut ptrs: Vec<PointerValue<'ctx>> = Vec::with_capacity(n);
    for (i, f) in lir.functions.iter().enumerate() {
        if !f.is_closure {
            ptrs.push(ptr_t.const_null());
            continue;
        }
        let nc = ncaps[i];
        if nc == usize::MAX {
            ptrs.push(ptr_t.const_null());
            continue;
        }
        let explicit = f.params.len() - nc;
        let thunk_name = format!("__rnx_clo_{i}");
        let mut param_tys: Vec<BasicMetadataTypeEnum> = Vec::with_capacity(explicit + 1);
        for _ in 0..(explicit + 1) {
            param_tys.push(i64t.into());
        }
        let thunk_ty = i64t.fn_type(&param_tys, false);
        let thunk = module.add_function(&thunk_name, thunk_ty, None);
        let ptr = thunk.as_global_value().as_pointer_value();
        ptrs.push(ptr);
        if define.is_some_and(|d| !d.contains(&i)) {
            continue;
        }
        let tb = context.create_builder();
        let entry = context.append_basic_block(thunk, "entry");
        tb.position_at_end(entry);
        let box_i = thunk
            .get_nth_param(0)
            .ok_or_else(|| Diagnostic::new(Code::E108, "llvm closure dispatch: missing box param"))?
            .into_int_value();
        let box_ptr = tb.build_int_to_ptr(box_i, ptr_t, "box").map_err(err)?;
        let load_at = |off: u64, tb: &Builder<'ctx>| -> Result<inkwell::values::IntValue<'ctx>, Diagnostic> {
            let base = tb.build_ptr_to_int(box_ptr, i64t, "").map_err(err)?;
            let addr = tb
                .build_int_add(base, i64t.const_int(off, false), "")
                .map_err(err)?;
            let p = tb.build_int_to_ptr(addr, ptr_t, "").map_err(err)?;
            Ok(tb
                .build_load(i64t, p, "")
                .map_err(err)?
                .into_int_value())
        };
        let mut callargs: Vec<BasicMetadataValueEnum> = Vec::with_capacity(f.params.len());
        for j in 0..explicit {
            let v = thunk
                .get_nth_param((j + 1) as u32)
                .ok_or_else(|| Diagnostic::new(Code::E108, "llvm closure dispatch: missing arg"))?
                .into_int_value();
            callargs.push(v.into());
        }
        let mut cap_vals: Vec<inkwell::values::IntValue<'ctx>> = Vec::with_capacity(nc);
        for j in 0..nc {
            if j + 1 == nc {
                let tag_off = 24u64 + (j as u64) * 16;
                let val_off = 32u64 + (j as u64) * 16;
                let tag = load_at(tag_off, &tb)?;
                let val = load_at(val_off, &tb)?;
                let is_genref = tb
                    .build_int_compare(
                        inkwell::IntPredicate::EQ,
                        tag,
                        i64t.const_int(runtime::native::TAG_GENREF as u64, false),
                        "",
                    )
                    .map_err(err)?;
                let before = tb.get_insert_block().ok_or_else(|| {
                    Diagnostic::new(Code::E108, "llvm closure dispatch: no insert block")
                })?;
                let resolve_bb = context.append_basic_block(thunk, "resolve");
                let cont_bb = context.append_basic_block(thunk, "cont");
                let dead_bb = context.append_basic_block(thunk, "dead");
                tb.build_conditional_branch(is_genref, resolve_bb, cont_bb)
                    .map_err(err)?;
                tb.position_at_end(resolve_bb);
                let site = tb
                    .build_call(genref_fn, &[val.into()], "")
                    .map_err(err)?;
                let gval = match site.try_as_basic_value() {
                    ValueKind::Basic(v) => v.into_int_value(),
                    ValueKind::Instruction(_) => {
                        return Err(Diagnostic::new(
                            Code::E108,
                            "llvm closure dispatch: genref returned void",
                        ));
                    }
                };
                let is_zero = tb
                    .build_int_compare(
                        inkwell::IntPredicate::EQ,
                        gval,
                        i64t.const_zero(),
                        "",
                    )
                    .map_err(err)?;
                tb.build_conditional_branch(is_zero, dead_bb, cont_bb)
                    .map_err(err)?;
                tb.position_at_end(dead_bb);
                tb.build_return(Some(&i64t.const_zero())).map_err(err)?;
                tb.position_at_end(cont_bb);
                let phi = tb.build_phi(i64t, "cap").map_err(err)?;
                phi.add_incoming(&[(&val, before), (&gval, resolve_bb)]);
                cap_vals.push(phi.as_basic_value().into_int_value());
            } else {
                cap_vals.push(load_at(32u64 + (j as u64) * 16, &tb)?);
            }
        }
        for v in cap_vals {
            callargs.push(v.into());
        }
        let actual = funcs.get(&f.name).ok_or_else(|| {
            Diagnostic::new(Code::E108, format!("llvm closure dispatch: missing `{}`", f.name))
        })?;
        let site = tb.build_call(*actual, &callargs, "res").map_err(err)?;
        let res = match site.try_as_basic_value() {
            ValueKind::Basic(v) => v,
            ValueKind::Instruction(_) => {
                return Err(Diagnostic::new(
                    Code::E108,
                    "llvm closure dispatch: closure returned void",
                ));
            }
        };
        tb.build_return(Some(&res)).map_err(err)?;
    }
    let arr_ty = ptr_t.array_type(n as u32);
    let table = module.add_global(arr_ty, None, "__rnx_closure_table");
    table.set_initializer(&ptr_t.const_array(&ptrs));
    table.set_constant(true);
    table.set_linkage(inkwell::module::Linkage::Private);
    let _ = table.set_alignment(8);
    Ok(())
}

fn lower_fn<'a>(
    context: &'a Context,
    _builder: &Builder,
    module: &LlModule<'a>,
    lir: &Module,
    funcs: &Arc<BTreeMap<Arc<str>, FunctionValue<'a>>>,
    foreigns: &Arc<BTreeMap<(Arc<str>, Arc<str>), FunctionValue<'a>>>,
    f_raw: &Function,
    _is_release: bool,
    debug_loc: Option<inkwell::debug_info::DILocation<'a>>,
    strings: &Arc<BTreeMap<String, inkwell::values::GlobalValue<'a>>>,
    cells: &Arc<Vec<inkwell::values::GlobalValue<'a>>>,
    bytes_fns: &Arc<BTreeMap<Arc<str>, FunctionValue<'a>>>,
    symbols: &RuntimeSymbols<'a>,
    dtor_adapters: &Arc<BTreeMap<Arc<str>, FunctionValue<'a>>>,
    funcs_overlay: &Arc<BTreeMap<Arc<str>, FunctionValue<'a>>>,
    dom: &lir::licm::DominatorTree,
    loops: &[lir::licm::NaturalLoop],
    exact_loops: &[lir::bce::ExactCountLoop],
) -> Result<(), Diagnostic> {
    let normalized;
    let f = {
        let rets = f_raw
            .blocks
            .iter()
            .filter(|b| matches!(b.term, Terminator::Ret(_)))
            .count();
        if rets >= 2 {
            normalized = lir::opt::single_exit(f_raw);
            &normalized
        } else {
            f_raw
        }
    };
    let fv = funcs[&*f.name];
    let i64t = context.i64_type();
    let entry = context.append_basic_block(fv, "entry");
    let RuntimeSymbols {
        alloc, release, genref_create, genref_get, genref_get_borrowed, genref_invalidate, tls_load, tls_store, retain, concat, string_split,
        streq, strcmp, int_to_str, uint_to_str, float_to_str, float32_to_str, float32_to_bits, float32_from_bits, bool_to_str,
        any_to_str, eq_any_str, eq_any, release_str, array_new, array_push, array_get, array_set,
        array_get_unchecked, array_set_unchecked, array_len, string_len, string_slice, string_index_of, string_index_of_from, string_trim,
        string_char_code_at, string_from_char_code, array_pop_fn, any_box, any_unbox, any_unbox_heap, any_retain, any_release_box,
        any_release, any_release_ptr, heap_track, closure_new, closure_set, closure_release, spawn_closure, join_val,
        join_err, task_val, task_err, pool_new, submit_handle, submit_closure, parallel_closure,
        fatal_span, release_array, thread_spawn, thread_join, clock_mono, clock_wall, dev_tick, crypto_random, prng_seed,
        prng_next, file_open, file_close, file_read, file_read_err, file_write, file_flush, file_seek,
        file_tell, file_lock, file_unlock, file_lock_err, file_from_handle, io_is_tty, io_winsize, io_read_line, io_set_raw, io_warn_missing_arg, uefi_println,
        uefi_write, wasi_println, wasi_eprintln, wasi_write, wasi_ewrite, path_exists, path_remove, fs_exists,
        fs_is_file, fs_is_dir, fs_stat, fs_stat_err, fs_read_dir, fs_read_dir_err, fs_glob, fs_glob_err,
        fs_read_link, fs_read_link_err, fs_canonicalize, fs_canonicalize_err, fs_remove, fs_remove_err, fs_remove_all, fs_remove_all_err, fs_mkdir_err, fs_copy_err,
        fs_move_err, fs_rename_err, fs_truncate_err, fs_chmod_err, fs_symlink_err, fs_fsync_err, fs_read_text, fs_read_text_err,
        fs_write_text, fs_write_text_err, fs_read_bytes, fs_read_bytes_err, fs_write_bytes, fs_write_bytes_err, fs_mmap, fs_mmap_err,
        fs_mmap_anon, fs_mmap_anon_err, fs_mmap_addr, fs_mmap_len, fs_mmap_flush, fs_mmap_close, test_assert, test_check, test_event,
        env_count, env_args_get, env_get, env_has, env_set, env_cwd, host_version, env_exit, net_connect,
        net_take_error, net_connect_wait, net_recv_wait, net_send_wait, net_recv_get, net_send_buf, net_recv_array, net_error_text,
        net_close, net_listener_bind, net_listener_bind_reuseport, net_listener_port, net_listener_accept_start, net_listener_accept_wait, net_listener_close, tls_connect_start, tls_handshake_start,
        tls_handshake_wait, tls_recv_wait, tls_send_wait, tls_recv_get, tls_error_text, tls_close, proc_pid, proc_remove_env,
        proc_all_env_count, proc_all_env_get, proc_chdir, proc_spawn, proc_run, proc_pid_of, proc_write_stdin, proc_read_stdout,
        proc_read_stderr, proc_close_stdin, proc_wait, proc_try_wait, proc_kill, proc_take_stdout, proc_take_stderr, proc_exit_code,
        proc_forget, os_platform, os_arch, os_hostname, os_tmpdir, os_homedir, os_cpu_count, os_uptime, cpu_features, cpu_has, hw_register, hw_register_code, hw_enable, hw_disable, hw_enabled, hw_end, port_in, port_out, asm_wait, asm_pause, asm_barrier, sysreg_read, sysreg_write, msr_read, msr_write, cpuid, rdtsc, cr3_read, cr3_write, invlpg, dc_cvac, ic_ivau, asm_dsb, asm_dmb, asm_isb,
        map_new, map_set, map_get, map_has, map_delete, map_len, map_clear, map_keys,
        map_values, gmap_new, gmap_free, gmap_set, gmap_get, gmap_has, gmap_delete, gmap_len,
        gmap_clear, gmap_keys, gmap_values, gmap_next_key, gmap_key_at, json_parse, json_parse_err, json_parse_typed, json_stringify_into, json_stringify, json_unwrap,
        dns_lookup_start, dns_lookup_wait, dns_lookup_get, dns_lookup_error, sync_atomic_get, black_box, sync_atomic_set, sync_atomic_fetch_add,
        sync_atomic_cas, ptr_atomic_load_i64, ptr_atomic_store_i64, ptr_atomic_fetch_add_i64, ptr_atomic_cas_i64, ptr_atomic_load_i8, ptr_atomic_store_i8, ptr_atomic_fetch_add_i8, ptr_atomic_cas_i8, array_sync_from_any, sync_channel_send, sync_channel_send_str, sync_channel_send_obj, sync_channel_send_array, sync_channel_recv, sync_channel_try_recv, sync_channel_len,
        fs_pool_depth, sync_channel_drop, debug_live, defer_push, defer_pop, defer_len, any_tag, obj_class,
        error_set, error_take, error_class, error_unbox, error_str, error_release,
        note_type, type_name, typeof_any, io_pretty, note_array_kind, note_fields, note_enum, note_namespace,
        array_slice, mutex_lock, mutex_unlock, mutex_try_lock, rwlock_read_lock, rwlock_read_unlock, rwlock_write_lock, rwlock_write_unlock,
        rwlock_try_read_lock, rwlock_try_write_lock, condvar_wait, condvar_wait_timeout, condvar_notify_one, condvar_notify_all, barrier_wait,
        vec_minnum, vec_maxnum, vec_sqrt, pool_init, pool_parallel_for, pool_join, pool_shutdown, math_sqrt,
        math_sin, math_cos, math_tan, math_atan2, math_pow, math_floor, math_ceil, math_round,
        math_log,
    } = *symbols;
    let fresh_roots = lir::escape::fresh_array_roots(f);
    let access_group = if fresh_roots.iter().all(|r| r.is_none()) {
        None
    } else {
        Some(context.metadata_node(&[]))
    };
    let mut induction_adds: BTreeSet<(usize, usize, Local, Local, Local)> = BTreeSet::new();
    let mut induction_ranges: Vec<Option<inkwell::values::MetadataValue>> = vec![None; f.locals.len()];
    let mut exact_trips: Vec<(usize, usize, u32)> = Vec::new();
    for t in exact_loops {
        induction_adds.insert((t.add_block, t.add_idx, t.add_dst, t.add_lhs, t.add_rhs));
        let lo = t.init.min(0);
        let hi = t.init.max(t.bound);
        // The range covers the bound itself: iv holds bound after the final
        // increment, so narrowing hi to bound would let LLVM fold the loop
        // exit check away.
        if hi < i64::MAX {
            let lot = context.i64_type().const_int(lo as u64, false);
            let hit = context.i64_type().const_int(hi as u64 + 1, false);
            if (t.iv as usize) >= induction_ranges.len() {
                induction_ranges.resize(t.iv as usize + 1, None);
            }
            induction_ranges[t.iv as usize] = Some(context.metadata_node(&[lot.into(), hit.into()]));
        }
        let trip: u64 = if t.init >= t.bound {
            0
        } else {
            (t.bound as i128 - t.init as i128) as u64
        };
        if trip <= u32::MAX as u64 {
            exact_trips.push((t.header, t.latch, trip as u32));
        }
    }
    exact_trips.sort();
    let mut cx = FnCx {
        context,
        sqrt_fn: {
            use inkwell::intrinsics::Intrinsic;
            Intrinsic::find("llvm.sqrt")
                .and_then(|i| i.get_declaration(module, &[context.f64_type().into()]))
        },
        sqrt32_fn: {
            use inkwell::intrinsics::Intrinsic;
            Intrinsic::find("llvm.sqrt")
                .and_then(|i| i.get_declaration(module, &[context.f32_type().into()]))
        },
        fma_fn: {
            use inkwell::intrinsics::Intrinsic;
            Intrinsic::find("llvm.fma")
                .and_then(|i| i.get_declaration(module, &[context.f64_type().into()]))
        },
        fma32_fn: {
            use inkwell::intrinsics::Intrinsic;
            Intrinsic::find("llvm.fma")
                .and_then(|i| i.get_declaration(module, &[context.f32_type().into()]))
        },
        tbaa_kind: context.get_kind_id("tbaa"),
        tbaa_header: {
            let zero = context.i64_type().const_int(0, false);
            let root = context.metadata_node(&[context.metadata_string("rnx").into()]);
            let ty =
                context.metadata_node(&[context.metadata_string("rnx.header").into(), root.into()]);
            context.metadata_node(&[ty.into(), ty.into(), zero.into()])
        },
        tbaa_payload: {
            let zero = context.i64_type().const_int(0, false);
            let root = context.metadata_node(&[context.metadata_string("rnx").into()]);
            let ty = context
                .metadata_node(&[context.metadata_string("rnx.payload").into(), root.into()]);
            context.metadata_node(&[ty.into(), ty.into(), zero.into()])
        },
        range_kind: context.get_kind_id("range"),
        acc_kind: context.get_kind_id("llvm.access.group"),
        access_group,
        fresh_array_root: fresh_roots
            .into_iter()
            .enumerate()
            .filter_map(|(local, root)| root.map(|r| (local as Local, r)))
            .collect(),
        induction_adds,
        induction_ranges: induction_ranges
            .into_iter()
            .enumerate()
            .filter_map(|(local, range)| range.map(|r| (local as Local, r)))
            .collect(),
        nonzero_divisors: lir::licm::proven_nonzero_locals(f)
            .into_iter()
            .enumerate()
            .filter_map(|(local, nonzero)| nonzero.then_some(local as Local))
            .collect(),
        exact_trips,
        closure_table: module.get_global("__rnx_closure_table"),
        dtor_adapters: Arc::clone(dtor_adapters),
        builder: context.create_builder(),
        funcs: Arc::clone(funcs),
        foreigns: Arc::clone(foreigns),
        funcs_overlay: Arc::clone(funcs_overlay),
        alloc,
        release,
        genref_create,
        genref_get,
        genref_get_borrowed,
        genref_invalidate,
        tls_load,
        tls_store,
        retain,
        concat,
        string_split,
        streq,
        strcmp,
        int_to_str,
        uint_to_str,
        float_to_str,
        float32_to_str,
        float32_to_bits,
        float32_from_bits,
        bool_to_str,
        any_to_str,
        eq_any_str,
        eq_any,
        release_str,
        array_new,
        array_push,
        array_get,
        array_set,
        array_get_unchecked,
        array_set_unchecked,
        array_len,
        string_len,
        string_slice,
        string_index_of,
        string_index_of_from,
        string_trim,
        string_char_code_at,
        string_from_char_code,
        array_pop_fn,
        any_box,
        any_unbox,
        any_unbox_heap,
        any_retain,
        any_release_box,
        any_release,
        any_release_ptr,
        heap_track,
        closure_new,
        closure_set,
        closure_release,
        spawn_closure,
        join_val,
        join_err,
        task_val,
        task_err,
        pool_new,
        submit_handle,
        submit_closure,
        parallel_closure,
        fatal_span,
        release_array,
        thread_spawn,
        thread_join,
        clock_mono,
        clock_wall,
        dev_tick,
        crypto_random,
        prng_seed,
        prng_next,
        file_open,
        file_close,
        file_read,
        file_read_err,
        file_write,
        file_flush,
        file_seek,
        file_tell,
        file_lock,
        file_unlock,
        file_lock_err,
        file_from_handle,
        io_is_tty,
        io_winsize,
        io_read_line,
        io_set_raw,
        io_warn_missing_arg,
        uefi_println,
        uefi_write,
        wasi_println,
        wasi_eprintln,
        wasi_write,
        wasi_ewrite,
        path_exists,
        path_remove,
        fs_exists,
        fs_is_file,
        fs_is_dir,
        fs_stat,
        fs_stat_err,
        fs_read_dir,
        fs_read_dir_err,
        fs_glob,
        fs_glob_err,
        fs_read_link,
        fs_read_link_err,
        fs_canonicalize,
        fs_canonicalize_err,
        fs_remove,
        fs_remove_err,
        fs_remove_all,
        fs_remove_all_err,
        fs_mkdir_err,
        fs_copy_err,
        fs_move_err,
        fs_rename_err,
        fs_truncate_err,
        fs_chmod_err,
        fs_symlink_err,
        fs_fsync_err,
        fs_read_text,
        fs_read_text_err,
        fs_write_text,
        fs_write_text_err,
        fs_read_bytes,
        fs_read_bytes_err,
        fs_write_bytes,
        fs_write_bytes_err,
        fs_mmap,
        fs_mmap_err,
        fs_mmap_anon,
        fs_mmap_anon_err,
        fs_mmap_addr,
        fs_mmap_len,
        fs_mmap_flush,
        fs_mmap_close,
        test_assert,
        test_check,
        test_event,
        env_count,
        env_args_get,
        env_get,
        env_has,
        env_set,
        env_cwd,
        host_version,
        env_exit,
        net_connect,
        net_take_error,
        net_connect_wait,
        net_recv_wait,
        net_send_wait,
        net_recv_get,
        net_send_buf,
        net_recv_array,
        net_error_text,
        net_close,
        net_listener_bind,
        net_listener_bind_reuseport,
        net_listener_port,
        net_listener_accept_start,
        net_listener_accept_wait,
        net_listener_close,
        tls_connect_start,
        tls_handshake_start,
        tls_handshake_wait,
        tls_recv_wait,
        tls_send_wait,
        tls_recv_get,
        tls_error_text,
        tls_close,
        proc_pid,
        proc_remove_env,
        proc_all_env_count,
        proc_all_env_get,
        proc_chdir,
        proc_spawn,
        proc_run,
        proc_pid_of,
        proc_write_stdin,
        proc_read_stdout,
        proc_read_stderr,
        proc_close_stdin,
        proc_wait,
        proc_try_wait,
        proc_kill,
        proc_take_stdout,
        proc_take_stderr,
        proc_exit_code,
        proc_forget,
        os_platform,
        os_arch,
        os_hostname,
        os_tmpdir,
        os_homedir,
        os_cpu_count,
        os_uptime,
        cpu_features,
        cpu_has,
        hw_register,
        hw_register_code,
        hw_enable,
        hw_disable,
        hw_enabled,
        hw_end,
        port_in,
        port_out,
        asm_wait,
        asm_pause,
        asm_barrier,
        sysreg_read,
        sysreg_write,
        msr_read,
        msr_write,
        cpuid,
        rdtsc,
        cr3_read,
        cr3_write,
        invlpg,
        dc_cvac,
        ic_ivau,
        asm_dsb,
        asm_dmb,
        asm_isb,
        math_sqrt,
        math_sin,
        math_cos,
        math_tan,
        math_atan2,
        math_pow,
        math_floor,
        math_ceil,
        math_round,
        math_log,
        map_new,
        map_set,
        map_get,
        map_has,
        map_delete,
        map_len,
        map_clear,
        map_keys,
        map_values,
        gmap_new,
        gmap_free,
        gmap_set,
        gmap_get,
        gmap_has,
        gmap_delete,
        gmap_len,
        gmap_clear,
        gmap_keys,
        gmap_values,
        gmap_next_key,
        gmap_key_at,
        json_parse,
        json_parse_err,
        json_parse_typed,
        json_stringify_into,
        json_stringify,
        json_unwrap,
        dns_lookup_start,
        dns_lookup_wait,
        dns_lookup_get,
        dns_lookup_error,
        sync_atomic_get,
        black_box,
        sync_atomic_set,
        sync_atomic_fetch_add,
        sync_atomic_cas,
        ptr_atomic_load_i64,
        ptr_atomic_store_i64,
        ptr_atomic_fetch_add_i64,
        ptr_atomic_cas_i64,
        ptr_atomic_load_i8,
        ptr_atomic_store_i8,
        ptr_atomic_fetch_add_i8,
        ptr_atomic_cas_i8,
        array_sync_from_any,
        sync_channel_send,
        sync_channel_send_str,
        sync_channel_send_obj,
        sync_channel_send_array,
        sync_channel_recv,
        sync_channel_try_recv,
        sync_channel_len,
        fs_pool_depth,
        sync_channel_drop,
        debug_live,
        defer_push,
        defer_pop,
        defer_len,
        any_tag,
        obj_class,
        error_set,
        error_take,
        error_class,
        error_unbox,
        error_str,
        error_release,
        note_type,
        type_name,
        typeof_any,
        io_pretty,
        note_array_kind,
        note_fields,
        note_enum,
        note_namespace,
        array_slice,
        mutex_lock,
        mutex_unlock,
        mutex_try_lock,
        rwlock_read_lock,
        rwlock_read_unlock,
        rwlock_write_lock,
        rwlock_write_unlock,
        rwlock_try_read_lock,
        rwlock_try_write_lock,
        condvar_wait,
        condvar_wait_timeout,
        condvar_notify_one,
        condvar_notify_all,
        barrier_wait,
        vec_minnum,
        vec_maxnum,
        vec_sqrt,
        pool_init,
        pool_parallel_for,
        pool_join,
        pool_shutdown,
        strings: Arc::clone(strings),
        cells: Arc::clone(cells),
        bytes_fns: Arc::clone(bytes_fns),
        locals: Vec::with_capacity(f.locals.len()),
        blocks: Vec::with_capacity(f.blocks.len()),
        stack_slots: Vec::new(),
        stack_next: 0,
        stack: stack_locals(f)
            .into_iter()
            .enumerate()
            .filter_map(|(local, is_stack)| is_stack.then_some(local as Local))
            .collect(),
        ftypes: f.locals.clone(),
        nonnull: lir::bce::nonnull_locals(f)
            .into_iter()
            .enumerate()
            .filter_map(|(local, is_nonnull)| is_nonnull.then_some(local as Local))
            .collect(),
        ret_slots: lir::instr::flat_sig(&f.ret).len().max(1),
        owned: BTreeSet::new(),
        ever_owned: BTreeSet::new(),
        nborrowed: f.params.len(),
        dom: dom.clone(),
        cur_block: 0,
        cur_instr: 0,
        writes: std::cell::RefCell::new(BTreeMap::new()),
        in_enum_dtor: f_raw.name.starts_with("__enum_dtor_"),
        naked: f.naked,
        naked_asm_done: false,
        defers: Vec::new(),
        defer_base: None,
        release_old_ok: BTreeMap::new(),
        copy_retain_ok: BTreeMap::new(),
        fn_fresh: BTreeMap::new(),
        any_str: BTreeSet::new(),
        ret_safe: BTreeMap::new(),
        param_shadows: vec![None; f.locals.len()],
        ever_union: BTreeSet::new(),
        lir_ptr: lir as *const Module,
    };
    for b in &f.blocks {
        lir::instr::walk_instrs(&b.instrs, &mut |ins| {
            if let Instr::Defer { body, .. } = ins {
                if !cx.defers.iter().any(|x| x == body) {
                    cx.defers.push(body.clone());
                }
            }
        });
    }
    {
        let stack_vec: Vec<bool> = (0..f.locals.len())
            .map(|i| cx.stack.contains(&(i as lir::instr::Local)))
            .collect();
        let exit_slot_from = if f.locals.len() > f_raw.locals.len() {
            f_raw.locals.len()
        } else {
            usize::MAX
        };
        let (sites, retains, fresh, any_str, ret_safe, ever_union) =
            lir::temp_sweep::release_old_sites(lir, f, &stack_vec, exit_slot_from);
        cx.release_old_ok = sites;
        cx.copy_retain_ok = retains;
        cx.fn_fresh = fresh;
        cx.any_str = any_str;
        cx.ret_safe = ret_safe;
        cx.ever_union = ever_union;
    }
    for _ in &f.blocks {
        cx.blocks.push(context.append_basic_block(fv, "bb"));
    }
    cx.builder.position_at_end(entry);
    if let Some(loc) = debug_loc {
        cx.builder.set_current_debug_location(loc);
    }
    if !cx.defers.is_empty() {
        let slot = cx.builder.build_alloca(i64t, "defer_base").map_err(err)?;
        cx.defer_base = Some(slot);
    }
    for t in f.locals.iter() {
        let aty = local_alloca_ty(context, t);
        let slot = cx.builder.build_alloca(aty, "l").map_err(err)?;
        cx.locals.push(slot);
    }
    for block in &f.blocks {
        for ins in &block.instrs {
            if let Instr::StackAlloc {
                instance_size: size,
                ..
            } = ins
            {
                let arrty = i64t.array_type(((*size as u64 + 7) / 8) as u32);
                let slot = cx.builder.build_alloca(arrty, "stk").map_err(err)?;
                cx.stack_slots.push(slot);
            }
        }
    }
    for (i, param) in fv.get_param_iter().enumerate() {
        cx.builder.build_store(cx.locals[i], param).map_err(err)?;
        let heap_param = matches!(
            f.locals.get(i),
            Some(
                LirType::Obj(_)
                    | LirType::Str
                    | LirType::Array(_)
                    | LirType::Enum(_)
                    | LirType::Error
                    | LirType::Any
                    | LirType::Closure
            )
        );
        if heap_param && !cx.stack.contains(&(i as lir::instr::Local)) {
            let sh = cx.builder.build_alloca(i64t, "psh").map_err(err)?;
            cx.builder.build_store(sh, param).map_err(err)?;
            if i < cx.param_shadows.len() {
                cx.param_shadows[i] = Some(sh);
            }
        }
    }
    for (n, t) in f.locals.iter().enumerate() {
        if matches!(
            t,
            LirType::Obj(_)
                | LirType::Str
                | LirType::Array(_)
                | LirType::Enum(_)
                | LirType::Error
                | LirType::Any
                | LirType::Closure
        ) && n >= cx.nborrowed
        {
            cx.builder
                .build_store(cx.locals[n], i64t.const_zero())
                .map_err(err)?;
        }
    }
    if let Some(slot) = cx.defer_base {
        let site = cx.builder.build_call(cx.defer_len, &[], "").map_err(err)?;
        match site.try_as_basic_value() {
            ValueKind::Basic(v) => {
                cx.builder.build_store(slot, v).map_err(err)?;
            }
            ValueKind::Instruction(_) => {
                return Err(Diagnostic::new(Code::E108, "llvm subset: defer base"));
            }
        }
    }
    cx.builder
        .build_unconditional_branch(cx.blocks[0])
        .map_err(err)?;
    for i in lir::opt::rpo_order(f) {
        let block = &f.blocks[i];
        cx.builder.position_at_end(cx.blocks[i]);
        cx.cur_block = i;
        for (ii, ins) in block.instrs.iter().enumerate() {
            cx.cur_instr = ii;
            lower_instr(&mut cx, lir, ins, &f.name)?;
        }
        lower_term(&mut cx, lir, &block.term, &f.ret)?;
    }
    tag_loop_facts(&cx, f, loops, exact_loops)?;
    if !(cfg!(debug_assertions) || llvm_verify_env()) {
        return Ok(());
    }
    if fv.verify(true) {
        Ok(())
    } else {
        Err(Diagnostic::new(
            Code::E108,
            format!("llvm verify failed in `{}`", f.name),
        ))
    }
}

fn llvm_verify_env() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        matches!(
            std::env::var("RNX_LLVM_VERIFY").as_deref(),
            Ok("1") | Ok("true")
        )
    })
}

fn lower_term(
    cx: &mut FnCx,
    lir: &Module,
    term: &Terminator,
    ret_ty: &LirType,
) -> Result<(), Diagnostic> {
    match term {
        Terminator::Unreachable { .. } => {
            cx.builder.build_unreachable().map_err(err)?;
        }
        Terminator::Ret(v) => {
            if cx.naked {
                cx.builder.build_unreachable().map_err(err)?;
                return Ok(());
            }
            let ret_locals = v.clone();
            // Releases must not drain tracking: later returns need the full set.
            let saved_owned = cx.owned.clone();
            let saved_ever = cx.ever_owned.clone();
            let mut live_set: BTreeSet<Local> = cx.ever_owned.clone();
            live_set.extend(cx.ever_union.iter().copied());
            if let Some(extra) = cx.ret_safe.get(&cx.cur_block) {
                live_set.extend(extra.iter().copied());
            }
            let live: Vec<Local> = live_set.iter().copied().collect();
            for l in live {
                if ret_locals.contains(&l) {
                    continue;
                }
                release_any(cx, lir, l, None, false)?;
            }
            if let Some(parent) = cx
                .builder
                .get_insert_block()
                .and_then(|b| b.get_parent())
            {
                for i in 0..cx.nborrowed {
                    let l = i as Local;
                    if ret_locals.contains(&l) || live_set.contains(&l) {
                        continue;
                    }
                    let Some(shadow) = cx.param_shadows.get(i).copied().flatten() else {
                        continue;
                    };
                    let cur = load(cx, l)?;
                    let shv = cx
                        .builder
                        .build_load(cx.context.i64_type(), shadow, "")
                        .map_err(err)?
                        .into_int_value();
                    let ne = cx
                        .builder
                        .build_int_compare(IntPredicate::NE, cur, shv, "preassign")
                        .map_err(err)?;
                    let then_bb = cx.context.append_basic_block(parent, "prel");
                    let merge_bb = cx.context.append_basic_block(parent, "prelm");
                    cx.builder
                        .build_conditional_branch(ne, then_bb, merge_bb)
                        .map_err(err)?;
                    cx.builder.position_at_end(then_bb);
                    release_any(cx, lir, l, None, false)?;
                    cx.builder.build_unconditional_branch(merge_bb).map_err(err)?;
                    cx.builder.position_at_end(merge_bb);
                }
            }
            cx.owned = saved_owned;
            cx.ever_owned = saved_ever;
            let r = match ret_locals.as_slice() {
                [] => cx.context.i64_type().const_zero().into(),
                [l] => {
                    let src_ty = cx.ftypes.get(*l as usize).cloned();
                    match src_ty {
                        Some(s) => match float_width_target(&s, ret_ty) {
                            Some(to_f32) => float_slot_bits(&cx, *l, to_f32)?.into(),
                            None => load_value(&cx, *l)?,
                        },
                        None => load_value(&cx, *l)?,
                    }
                }
                ls => {
                    let fields: Vec<BasicTypeEnum> = ls
                        .iter()
                        .map(|l| match cx.ftypes.get(*l as usize) {
                            Some(LirType::Vec4f) => cx.context.f32_type().vec_type(4).into(),
                            Some(LirType::Vec4i) => cx.context.i32_type().vec_type(4).into(),
                            _ => cx.context.i64_type().into(),
                        })
                        .collect();
                    let st = cx.context.struct_type(&fields, false);
                    let mut agg = st.get_undef();
                    for (i, l) in ls.iter().enumerate() {
                        let val = load_value(cx, *l)?;
                        agg = cx
                            .builder
                            .build_insert_value(agg, val, i as u32, "tup")
                            .map_err(err)?
                            .into_struct_value();
                    }
                    agg.into()
                }
            };
            cx.builder.build_return(Some(&r)).map_err(err)?;
        }
        Terminator::Br(bb) => {
            cx.builder
                .build_unconditional_branch(cx.blocks[*bb])
                .map_err(err)?;
        }
        Terminator::Throw { src, catch, .. } => {
            let st = cx
                .ftypes
                .get(*src as usize)
                .cloned()
                .unwrap_or(LirType::Any);
            let payload: inkwell::values::IntValue = match st {
                LirType::Str | LirType::Error => {
                    let v = load(cx, *src)?;
                    let ptr = as_ptr(cx, v)?;
                    emit_retain(cx, ptr, false)?;
                    v
                }
                LirType::Obj(_) => {
                    let v = load(cx, *src)?;
                    let ptr = as_ptr(cx, v)?;
                    emit_retain(cx, ptr, false)?;
                    let one = cx.context.i64_type().const_int(1, false);
                    cx.builder.build_or(v, one, "errtag").map_err(err)?
                }
                LirType::I64 | LirType::I8 => {
                    let v = load(cx, *src)?;
                    let site = cx
                        .builder
                        .build_call(cx.int_to_str, &[v.into()], "")
                        .map_err(err)?;
                    match site.try_as_basic_value() {
                        ValueKind::Basic(x) => {
                            let ptr = x.into_pointer_value();
                            cx.builder
                                .build_ptr_to_int(ptr, cx.context.i64_type(), "")
                                .map_err(err)?
                        }
                        ValueKind::Instruction(_) => {
                            return Err(Diagnostic::new(Code::E108, "llvm subset: tostr returned void"));
                        }
                    }
                }
                LirType::U64 => {
                    let v = load(cx, *src)?;
                    let site = cx
                        .builder
                        .build_call(cx.uint_to_str, &[v.into()], "")
                        .map_err(err)?;
                    match site.try_as_basic_value() {
                        ValueKind::Basic(x) => {
                            let ptr = x.into_pointer_value();
                            cx.builder
                                .build_ptr_to_int(ptr, cx.context.i64_type(), "")
                                .map_err(err)?
                        }
                        ValueKind::Instruction(_) => {
                            return Err(Diagnostic::new(
                                Code::E108,
                                "llvm subset: throw int convert",
                            ));
                        }
                    }
                }
                LirType::F64(_) => {
                    let v = load(cx, *src)?;
                    let site = cx
                        .builder
                        .build_call(cx.float_to_str, &[v.into()], "")
                        .map_err(err)?;
                    match site.try_as_basic_value() {
                        ValueKind::Basic(x) => {
                            let ptr = x.into_pointer_value();
                            cx.builder
                                .build_ptr_to_int(ptr, cx.context.i64_type(), "")
                                .map_err(err)?
                        }
                        ValueKind::Instruction(_) => {
                            return Err(Diagnostic::new(
                                Code::E108,
                                "llvm subset: throw float convert",
                            ));
                        }
                    }
                }
                LirType::F32(_) => {
                    let v = float_of(cx, *src, true)?;
                    let site = cx
                        .builder
                        .build_call(cx.float32_to_str, &[v.into()], "")
                        .map_err(err)?;
                    match site.try_as_basic_value() {
                        ValueKind::Basic(x) => {
                            let ptr = x.into_pointer_value();
                            cx.builder
                                .build_ptr_to_int(ptr, cx.context.i64_type(), "")
                                .map_err(err)?
                        }
                        ValueKind::Instruction(_) => {
                            return Err(Diagnostic::new(
                                Code::E108,
                                "llvm subset: throw float convert",
                            ));
                        }
                    }
                }
                LirType::Bool => {
                    let v = load(cx, *src)?;
                    let site = cx
                        .builder
                        .build_call(cx.bool_to_str, &[v.into()], "")
                        .map_err(err)?;
                    match site.try_as_basic_value() {
                        ValueKind::Basic(x) => {
                            let ptr = x.into_pointer_value();
                            cx.builder
                                .build_ptr_to_int(ptr, cx.context.i64_type(), "")
                                .map_err(err)?
                        }
                        ValueKind::Instruction(_) => {
                            return Err(Diagnostic::new(
                                Code::E108,
                                "llvm subset: throw bool convert",
                            ));
                        }
                    }
                }
                _ => {
                    return Err(Diagnostic::new(Code::E108, "llvm subset: throw payload"));
                }
            };
            if let Some((bb, bind, _depth)) = catch {
                store(cx, *bind, payload.into())?;
                if !cx.stack.contains(bind) {
                    own(cx, *bind);
                }
                cx.builder
                    .build_unconditional_branch(cx.blocks[*bb])
                    .map_err(err)?;
                return Ok(());
            }
            cx.builder
                .build_call(cx.error_set, &[payload.into()], "")
                .map_err(err)?;
            if cx.ret_slots <= 1 {
                let z = cx.context.i64_type().const_zero();
                cx.builder.build_return(Some(&z)).map_err(err)?;
            } else {
                let fields: Vec<inkwell::types::BasicTypeEnum> = (0..cx.ret_slots)
                    .map(|_| cx.context.i64_type().into())
                    .collect();
                let st = cx.context.struct_type(&fields, false);
                let mut agg = st.get_undef();
                for i in 0..cx.ret_slots {
                    let z = cx.context.i64_type().const_zero();
                    agg = cx
                        .builder
                        .build_insert_value(agg, z, i as u32, "errz")
                        .map_err(err)?
                        .into_struct_value();
                }
                cx.builder.build_return(Some(&agg)).map_err(err)?;
            }
        }
        Terminator::BrErr {
            catch_bb,
            catch_bind,
            next_bb,
            depth,
            ..
        } => {
            emit_run_defers(cx, lir, *depth)?;
            let site = cx
                .builder
                .build_call(cx.error_take, &[], "errtake")
                .map_err(err)?;
            let w = match site.try_as_basic_value() {
                ValueKind::Basic(x) => x.into_int_value(),
                ValueKind::Instruction(_) => {
                    return Err(Diagnostic::new(Code::E108, "llvm subset: error take"));
                }
            };
            store(cx, *catch_bind, w.into())?;
            if !cx.stack.contains(catch_bind) {
                own(cx, *catch_bind);
            }
            let zero = cx.context.i64_type().const_zero();
            let is_err = cx
                .builder
                .build_int_compare(inkwell::IntPredicate::NE, w, zero, "iserr")
                .map_err(err)?;
            cx.builder
                .build_conditional_branch(is_err, cx.blocks[*catch_bb], cx.blocks[*next_bb])
                .map_err(err)?;
        }
        Terminator::BrIf {
            cond,
            then_bb,
            else_bb,
            ..
        } => {
            let c = load(cx, *cond)?;
            let zero = cx.context.i64_type().const_zero();
            let t = cx
                .builder
                .build_int_compare(inkwell::IntPredicate::NE, c, zero, "br")
                .map_err(err)?;
            cx.builder
                .build_conditional_branch(t, cx.blocks[*then_bb], cx.blocks[*else_bb])
                .map_err(err)?;
        }
        Terminator::Switch {
            scrut,
            cases,
            default,
            ..
        } => {
            let disc = match cx.ftypes.get(*scrut as usize) {
                Some(LirType::Enum(_)) => {
                    let base = load(cx, *scrut)?;
                    let at = byte_ptr(cx, base, 16)?;
                    cx.builder
                        .build_load(cx.context.i64_type(), at, "tag")
                        .map_err(err)?
                        .into_int_value()
                }
                _ => load(cx, *scrut)?,
            };
            enum Arm<'x> {
                Int(i64),
                Check(inkwell::values::IntValue<'x>),
            }
            let mut arms: Vec<Arm> = Vec::with_capacity(cases.len());
            for (pat, _) in cases.iter() {
                match pat {
                    SwitchPat::Int(n) => arms.push(Arm::Int(*n)),
                    SwitchPat::Enum { variant, .. } => arms.push(Arm::Int(*variant as i64)),
                    SwitchPat::Is { source, check, .. } => {
                        use lir::instr::IsDecision;
                        let cond: Option<inkwell::values::IntValue> = match check {
                            IsDecision::Const(false) => None,
                            IsDecision::Const(true) => {
                                let one = cx.context.i64_type().const_int(1, false);
                                Some(
                                    cx.builder
                                        .build_int_compare(
                                            inkwell::IntPredicate::EQ,
                                            one,
                                            one,
                                            "sw_true",
                                        )
                                        .map_err(err)?,
                                )
                            }
                            IsDecision::Tag(pt) => {
                                let v = load(cx, *source)?;
                                let site = cx
                                    .builder
                                    .build_call(cx.any_tag, &[v.into()], "")
                                    .map_err(err)?;
                                let t = match site.try_as_basic_value() {
                                    ValueKind::Basic(x) => x.into_int_value(),
                                    ValueKind::Instruction(_) => {
                                        return Err(Diagnostic::new(
                                            Code::E108,
                                            "llvm subset: switch tag call",
                                        ));
                                    }
                                };
                                let want = cx.context.i64_type().const_int(*pt as u64, true);
                                Some(
                                    cx.builder
                                        .build_int_compare(
                                            inkwell::IntPredicate::EQ,
                                            t,
                                            want,
                                            "sw_is",
                                        )
                                        .map_err(err)?,
                                )
                            }
                            IsDecision::Class(ci) => {
                                let class_fn = if matches!(
                                    cx.ftypes.get(*source as usize),
                                    Some(LirType::Error)
                                ) {
                                    cx.error_class
                                } else {
                                    cx.obj_class
                                };
                                let v = load(cx, *source)?;
                                let site = cx
                                    .builder
                                    .build_call(class_fn, &[v.into()], "")
                                    .map_err(err)?;
                                let t = match site.try_as_basic_value() {
                                    ValueKind::Basic(x) => x.into_int_value(),
                                    ValueKind::Instruction(_) => {
                                        return Err(Diagnostic::new(
                                            Code::E108,
                                            "llvm subset: switch class call",
                                        ));
                                    }
                                };
                                let mut acc: Option<inkwell::values::IntValue> = None;
                                for sub in
                                    std::iter::once(*ci).chain(lir::instr::subclasses_of(lir, *ci))
                                {
                                    let want =
                                        cx.context.i64_type().const_int(sub as u64 + 1, false);
                                    let eq = cx
                                        .builder
                                        .build_int_compare(
                                            inkwell::IntPredicate::EQ,
                                            t,
                                            want,
                                            "sw_is",
                                        )
                                        .map_err(err)?;
                                    acc = Some(match acc {
                                        Some(prev) => {
                                            cx.builder.build_or(prev, eq, "sw_or").map_err(err)?
                                        }
                                        None => eq,
                                    });
                                }
                                Some(acc.ok_or_else(|| {
                                    Diagnostic::new(
                                        Code::E108,
                                        "llvm subset: empty class hierarchy in is-check",
                                    )
                                })?)
                            }
                            IsDecision::Iface(ii) => {
                                let class_fn = if matches!(
                                    cx.ftypes.get(*source as usize),
                                    Some(LirType::Error)
                                ) {
                                    cx.error_class
                                } else {
                                    cx.obj_class
                                };
                                let v = load(cx, *source)?;
                                let site = cx
                                    .builder
                                    .build_call(class_fn, &[v.into()], "")
                                    .map_err(err)?;
                                let t = match site.try_as_basic_value() {
                                    ValueKind::Basic(x) => x.into_int_value(),
                                    ValueKind::Instruction(_) => {
                                        return Err(Diagnostic::new(
                                            Code::E108,
                                            "llvm subset: switch iface call",
                                        ));
                                    }
                                };
                                let mut acc: Option<inkwell::values::IntValue> = None;
                                for (ci, c) in lir.classes.iter().enumerate() {
                                    if !c.ifaces.contains(ii) {
                                        continue;
                                    }
                                    let want =
                                        cx.context.i64_type().const_int(ci as u64 + 1, false);
                                    let eq = cx
                                        .builder
                                        .build_int_compare(
                                            inkwell::IntPredicate::EQ,
                                            t,
                                            want,
                                            "sw_iface",
                                        )
                                        .map_err(err)?;
                                    acc = Some(match acc {
                                        Some(prev) => {
                                            cx.builder.build_or(prev, eq, "sw_or").map_err(err)?
                                        }
                                        None => eq,
                                    });
                                }
                                Some(match acc {
                                    Some(v) => v,
                                    None => {
                                        let z = cx.context.i64_type().const_zero();
                                        cx.builder
                                            .build_int_compare(
                                                inkwell::IntPredicate::EQ,
                                                t,
                                                z,
                                                "sw_never",
                                            )
                                            .map_err(err)?
                                    }
                                })
                            }
                            IsDecision::EnumVar { variant, .. } => {
                                arms.push(Arm::Int(*variant as i64));
                                None
                            }
                        };
                        if let Some(c) = cond {
                            arms.push(Arm::Check(c));
                        }
                    }
                    _ => return Err(Diagnostic::new(Code::E108, "llvm subset: switch pattern")),
                }
            }
            if arms.is_empty() {
                cx.builder
                    .build_unconditional_branch(cx.blocks[*default])
                    .map_err(err)?;
                return Ok(());
            }
            let fv = cx
                .builder
                .get_insert_block()
                .and_then(|b| b.get_parent())
                .ok_or_else(|| {
                    Diagnostic::new(Code::E108, "llvm subset: switch outside function")
                })?;
            let mut nexts = Vec::with_capacity(arms.len().saturating_sub(1));
            for _ in 1..arms.len() {
                nexts.push(cx.context.append_basic_block(fv, "sw_next"));
            }
            for (i, arm) in arms.iter().enumerate() {
                let t = match arm {
                    Arm::Int(n) => {
                        let want = cx.context.i64_type().const_int(*n as u64, true);
                        cx.builder
                            .build_int_compare(inkwell::IntPredicate::EQ, disc, want, "sw_eq")
                            .map_err(err)?
                    }
                    Arm::Check(c) => *c,
                };
                let else_bb = if i + 1 < arms.len() {
                    nexts[i]
                } else {
                    cx.blocks[*default]
                };
                cx.builder
                    .build_conditional_branch(t, cx.blocks[cases[i].1], else_bb)
                    .map_err(err)?;
                if i + 1 < arms.len() {
                    cx.builder.position_at_end(nexts[i]);
                }
            }
        }
        _ => {
            return Err(Diagnostic::new(
                Code::E108,
                "llvm subset: unsupported terminator",
            ));
        }
    }
    Ok(())
}

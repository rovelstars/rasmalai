use super::*;

pub use runtime::native::CpuBundle;

pub fn bundles_for_triple(triple: &str) -> &'static [CpuBundle] {
    runtime::native::cpu_bundles_for_triple(triple)
}

pub fn triple_versions(triple: &str) -> bool {
    !bundles_for_triple(triple).is_empty()
}

pub fn clone_name(base: &str, suffix: &str) -> String {
    let mut out = String::with_capacity(base.len() + suffix.len());
    out.push_str(base);
    out.push_str(suffix);
    out
}

fn err<E: std::fmt::Display>(msg: E) -> Diagnostic {
    Diagnostic::new(Code::E108, format!("dispatch stub: {msg}"))
}

fn mark_atomic(builder: &Builder, ordering: inkwell::AtomicOrdering) -> Result<(), Diagnostic> {
    let inst = builder
        .get_insert_block()
        .and_then(|b| b.get_last_instruction())
        .ok_or_else(|| err("no instruction to mark atomic"))?;
    inst.set_atomic_ordering(ordering).map_err(err)
}

fn tail_call_return(
    builder: &Builder,
    stub: FunctionValue,
    callee: FunctionValue,
    args: &[BasicMetadataValueEnum],
) -> Result<(), Diagnostic> {
    let site = builder.build_call(callee, args, "r").map_err(err)?;
    site.set_tail_call(true);
    if stub.get_type().get_return_type().is_some() {
        match site.try_as_basic_value() {
            ValueKind::Basic(v) => {
                builder.build_return(Some(&v)).map_err(err)?;
            }
            ValueKind::Instruction(_) => return Err(err("clone returned void")),
        }
    } else {
        builder.build_return(None).map_err(err)?;
    }
    Ok(())
}

pub(super) fn synthesize_dispatch<'ctx>(
    context: &'ctx Context,
    module: &LlModule<'ctx>,
    stub: FunctionValue<'ctx>,
    targets: &[FunctionValue<'ctx>],
    bundles: &[CpuBundle],
    features_fn: FunctionValue<'ctx>,
) -> Result<(), Diagnostic> {
    if targets.len() != bundles.len() || targets.is_empty() {
        return Err(err(format!(
            "want one target per bundle, got {} targets for {} bundles",
            targets.len(),
            bundles.len()
        )));
    }
    let ptr_t = context.ptr_type(inkwell::AddressSpace::default());
    let i64t = context.i64_type();
    let stub_name = stub.get_name().to_string_lossy().into_owned();
    let mut cache_name = String::from("rnx_dispatch_cache_");
    for ch in stub_name.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            cache_name.push(ch);
        } else {
            cache_name.push('_');
        }
    }
    let cache = module.add_global(ptr_t, None, &cache_name);
    cache.set_linkage(inkwell::module::Linkage::Private);
    cache.set_initializer(&ptr_t.const_null());
    cache.set_alignment(8);

    let builder = context.create_builder();
    let entry = context.append_basic_block(stub, "dispatch_entry");
    let cached_bb = context.append_basic_block(stub, "dispatch_cached");
    let resolve_bb = context.append_basic_block(stub, "dispatch_resolve");
    let args: Vec<BasicMetadataValueEnum> = stub.get_params().iter().map(|p| (*p).into()).collect();

    builder.position_at_end(entry);
    let loaded = builder
        .build_load(ptr_t, cache.as_pointer_value(), "cached")
        .map_err(err)?;
    mark_atomic(&builder, inkwell::AtomicOrdering::Acquire)?;
    let loaded_ptr = loaded.into_pointer_value();
    let loaded_int = builder
        .build_ptr_to_int(loaded_ptr, i64t, "cached_int")
        .map_err(err)?;
    let is_null = builder
        .build_int_compare(
            inkwell::IntPredicate::EQ,
            loaded_int,
            i64t.const_zero(),
            "cache_empty",
        )
        .map_err(err)?;
    builder
        .build_conditional_branch(is_null, resolve_bb, cached_bb)
        .map_err(err)?;

    builder.position_at_end(cached_bb);
    let site = builder.build_indirect_call(stub.get_type(), loaded_ptr, &args, "r").map_err(err)?;
    site.set_tail_call(true);
    if stub.get_type().get_return_type().is_some() {
        match site.try_as_basic_value() {
            ValueKind::Basic(v) => {
                builder.build_return(Some(&v)).map_err(err)?;
            }
            ValueKind::Instruction(_) => return Err(err("clone returned void")),
        }
    } else {
        builder.build_return(None).map_err(err)?;
    }

    builder.position_at_end(resolve_bb);
    let site = builder.build_call(features_fn, &[], "mask").map_err(err)?;
    let mask = match site.try_as_basic_value() {
        ValueKind::Basic(v) => v.into_int_value(),
        ValueKind::Instruction(_) => return Err(err("features probe returned void")),
    };
    for (bundle, target) in bundles.iter().zip(targets.iter()).skip(1).rev() {
        let fits = builder
            .build_int_compare(
                inkwell::IntPredicate::EQ,
                builder
                    .build_and(mask, i64t.const_int(bundle.required_mask, false), "masked")
                    .map_err(err)?,
                i64t.const_int(bundle.required_mask, false),
                "fits",
            )
            .map_err(err)?;
        let yes = context.append_basic_block(stub, &format!("dispatch_{}", bundle.name));
        let next = context.append_basic_block(stub, &format!("dispatch_next_{}", bundle.name));
        builder
            .build_conditional_branch(fits, yes, next)
            .map_err(err)?;
        builder.position_at_end(yes);
        let chosen = *target;
        builder.build_store(cache.as_pointer_value(), chosen.as_global_value().as_pointer_value()).map_err(err)?;
        mark_atomic(&builder, inkwell::AtomicOrdering::Release)?;
        tail_call_return(&builder, stub, chosen, &args)?;
        builder.position_at_end(next);
    }
    builder
        .build_store(cache.as_pointer_value(), targets[0].as_global_value().as_pointer_value())
        .map_err(err)?;
    mark_atomic(&builder, inkwell::AtomicOrdering::Release)?;
    tail_call_return(&builder, stub, targets[0], &args)?;
    Ok(())
}

fn define_name(line: &str) -> Option<String> {
    let at = line.find('@')?;
    let rest = &line[at + 1..];
    if let Some(quoted) = rest.strip_prefix('"') {
        let end = quoted.find('"')?;
        Some(quoted[..end].to_string())
    } else {
        let end = rest.find('(')?;
        Some(rest[..end].trim().to_string())
    }
}

pub(super) fn dedupe_clones(module: &LlModule, bundles: &[CpuBundle]) -> usize {
    use inkwell::values::AsValueRef;
    if bundles.len() < 2 {
        return 0;
    }
    let text = module.print_to_string().to_string();
    let mut bodies: BTreeMap<String, String> = BTreeMap::new();
    let mut current: Option<String> = None;
    let mut body: Vec<&str> = Vec::new();
    for line in text.lines() {
        if line.starts_with("define ") {
            current = define_name(line);
            body = Vec::new();
            continue;
        }
        if let Some(name) = &current {
            if line == "}" {
                bodies.insert(name.clone(), body.join("\n"));
                current = None;
            } else if !line.contains("target-cpu") && !line.contains("target-features") {
                body.push(line.trim());
            }
        }
    }
    // Only bundles with identical (target-cpu, target-features) attribute
    // sets can dedupe against each other. IR-identical bodies under
    // different target attributes still differ in machine code: the
    // backend selects wider instructions per function attributes, which
    // the IR text does not show. Cross-bundle dedupe would silently
    // collapse every fat clone to the baseline body.
    let mut removed = 0usize;
    for (idx, bundle) in bundles.iter().enumerate() {
        let keeper = bundles[..idx]
            .iter()
            .find(|b| b.target_cpu == bundle.target_cpu && b.target_features == bundle.target_features);
        let Some(keeper) = keeper else {
            continue;
        };
        let names: Vec<String> = bodies
            .keys()
            .filter(|n| {
                n.ends_with(bundle.suffix)
                    && bodies.contains_key(&format!(
                        "{}{}",
                        &n[..n.len() - bundle.suffix.len()],
                        keeper.suffix
                    ))
            })
            .cloned()
            .collect();
        for name in names {
            let base = &name[..name.len() - bundle.suffix.len()];
            let keeper_name = format!("{base}{}", keeper.suffix);
            let Some(keeper_body) = bodies.get(&keeper_name) else {
                continue;
            };
            if bodies.get(&name) != Some(keeper_body) {
                continue;
            }
            let (Some(clone_fn), Some(keeper_fn)) =
                (module.get_function(&name), module.get_function(&keeper_name))
            else {
                continue;
            };
            unsafe {
                llvm_sys::core::LLVMReplaceAllUsesWith(
                    clone_fn.as_value_ref(),
                    keeper_fn.as_value_ref(),
                );
                llvm_sys::core::LLVMDeleteFunction(clone_fn.as_value_ref());
            }
            removed += 1;
        }
    }
    removed
}

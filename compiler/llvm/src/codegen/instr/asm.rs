use super::*;

#[derive(Clone, Copy, PartialEq)]
enum Ty {
    I64,
    I32,
    Vec128,
    Vec256,
}

fn ty_of<'ctx>(cx: &FnCx<'ctx>, t: Ty) -> BasicTypeEnum<'ctx> {
    match t {
        Ty::I64 => cx.context.i64_type().into(),
        Ty::I32 => cx.context.i32_type().into(),
        Ty::Vec128 => cx.context.i8_type().vec_type(16).into(),
        Ty::Vec256 => cx.context.i8_type().vec_type(32).into(),
    }
}

fn reg_name(arch: &str, kind: AsmRegKind, reg: i64) -> Result<(String, Ty), Diagnostic> {
    let bad = || {
        Diagnostic::new(
            Code::E108,
            format!("inline asm: register index {reg} is not a literal register for {arch}"),
        )
    };
    match (arch, kind) {
        ("x86_64", AsmRegKind::VReg) => {
            if (16..32).contains(&reg) {
                Ok((format!("ymm{}", reg - 16), Ty::Vec256))
            } else if (0..16).contains(&reg) {
                Ok((format!("xmm{reg}"), Ty::Vec128))
            } else {
                Err(bad())
            }
        }
        ("x86_64", AsmRegKind::WReg) => {
            const W: [&str; 16] = [
                "eax", "ecx", "edx", "ebx", "esp", "ebp", "esi", "edi", "r8d", "r9d", "r10d",
                "r11d", "r12d", "r13d", "r14d", "r15d",
            ];
            if (0..16).contains(&reg) {
                Ok((W[reg as usize].to_string(), Ty::I32))
            } else {
                Err(bad())
            }
        }
        ("x86_64", AsmRegKind::Reg) => {
            const G: [&str; 16] = [
                "rax", "rcx", "rdx", "rbx", "rsp", "rbp", "rsi", "rdi", "r8", "r9", "r10", "r11",
                "r12", "r13", "r14", "r15",
            ];
            if (0..16).contains(&reg) {
                Ok((G[reg as usize].to_string(), Ty::I64))
            } else {
                Err(bad())
            }
        }
        ("aarch64", AsmRegKind::VReg) => {
            if (32..48).contains(&reg) {
                Ok((format!("v{}", reg - 32), Ty::Vec128))
            } else if (0..32).contains(&reg) {
                Ok((format!("v{reg}"), Ty::Vec128))
            } else {
                Err(bad())
            }
        }
        ("aarch64", AsmRegKind::WReg) => {
            if (0..31).contains(&reg) {
                Ok((format!("w{reg}"), Ty::I32))
            } else if reg == 31 {
                Ok(("sp".to_string(), Ty::I32))
            } else {
                Err(bad())
            }
        }
        ("aarch64", AsmRegKind::Reg) => {
            if (0..31).contains(&reg) {
                Ok((format!("x{reg}"), Ty::I64))
            } else if reg == 31 {
                Ok(("sp".to_string(), Ty::I64))
            } else {
                Err(bad())
            }
        }
        _ => Err(Diagnostic::new(
            Code::E108,
            format!("inline asm: unsupported arch `{arch}`"),
        )),
    }
}

fn const_imm(lir: &Module, fname: &str, mut local: Local) -> Option<i64> {
    let f = &lir.functions[lir.fn_index.get(fname).copied()?];
    for _ in 0..16 {
        let mut found: Option<Option<i64>> = None;
        for block in &f.blocks {
            for ins in &block.instrs {
                match ins {
                    Instr::Const {
                        dst,
                        lit: Lit::Int(v),
                        ..
                    } if *dst == local => found = Some(Some(*v)),
                    Instr::Const {
                        dst,
                        lit: Lit::UInt(v),
                        ..
                    } if *dst == local => found = Some(Some(*v as i64)),
                    Instr::Copy { dst, src, .. } | Instr::Cast { dst, src, .. }
                        if *dst == local =>
                    {
                        found = Some(Some(i64::MIN + *src as i64));
                    }
                    _ => {}
                }
            }
        }
        match found? {
            Some(v) if v < i64::MIN / 2 => local = (v - i64::MIN) as Local,
            other => return other,
        }
    }
    None
}

fn has_ymm_feature(lir: &Module, fname: &str) -> bool {
    let Some(f) = lir.fn_index.get(fname).and_then(|i| lir.functions.get(*i)) else {
        return false;
    };
    f.target_features.iter().any(|feat| feat.starts_with("avx"))
}

fn load_as<'ctx>(cx: &mut FnCx<'ctx>, src: Local, t: Ty, ymm_ok: bool) -> Result<BasicValueEnum<'ctx>, Diagnostic> {
    match t {
        Ty::I64 => Ok(load(cx, src)?.into()),
        Ty::I32 => Ok(cx
            .builder
            .build_int_truncate(load(cx, src)?, cx.context.i32_type(), "asmw")
            .map_err(err)?
            .into()),
        Ty::Vec128 => {
            if matches!(
                cx.ftypes.get(src as usize),
                Some(LirType::Vec4f) | Some(LirType::Vec4i)
            ) {
                let v = load_vec(cx, src)?;
                Ok(cx
                    .builder
                    .build_bit_cast(v, cx.context.i8_type().vec_type(16), "asmv")
                    .map_err(err)?
                    .into())
            } else {
                let bits = cx
                    .builder
                    .build_int_truncate(load(cx, src)?, cx.context.i8_type(), "asmb")
                    .map_err(err)?;
                let zero = cx.context.i8_type().vec_type(16).const_zero();
                let one = cx
                    .builder
                    .build_insert_element(zero, bits, cx.context.i32_type().const_int(0, false), "asm1")
                    .map_err(err)?;
                let mask = cx.context.i8_type().vec_type(16).const_zero();
                Ok(cx
                    .builder
                    .build_shuffle_vector(one, one, mask, "asmsp")
                    .map_err(err)?
                    .into())
            }
        }
        Ty::Vec256 => {
            if !ymm_ok {
                return Err(Diagnostic::new(
                    Code::E108,
                    "inline asm: ymm register operands need a 256-bit local, which LIR vector locals (128-bit) cannot hold; use xmm operands or wait for a 256-bit vector type",
                ));
            }
            if matches!(
                cx.ftypes.get(src as usize),
                Some(LirType::Vec4f) | Some(LirType::Vec4i)
            ) {
                let v = load_vec(cx, src)?;
                let low = cx
                    .builder
                    .build_bit_cast(v, cx.context.i8_type().vec_type(16), "asmv")
                    .map_err(err)?
                    .into_vector_value();
                let mut wide = cx.context.i8_type().vec_type(32).const_zero();
                for i in 0..16u64 {
                    let idx = cx.context.i32_type().const_int(i, false);
                    let elem = cx
                        .builder
                        .build_extract_element(low, idx, "asmlo")
                        .map_err(err)?;
                    wide = cx
                        .builder
                        .build_insert_element(wide, elem, idx, "asmhi")
                        .map_err(err)?;
                }
                Ok(wide.into())
            } else {
                let bits = cx
                    .builder
                    .build_int_truncate(load(cx, src)?, cx.context.i8_type(), "asmb")
                    .map_err(err)?;
                let zero = cx.context.i8_type().vec_type(32).const_zero();
                let one = cx
                    .builder
                    .build_insert_element(zero, bits, cx.context.i32_type().const_int(0, false), "asm1")
                    .map_err(err)?;
                let mask = cx.context.i32_type().vec_type(32).const_zero();
                Ok(cx
                    .builder
                    .build_shuffle_vector(one, one, mask, "asmsp")
                    .map_err(err)?
                    .into())
            }
        }
    }
}

fn template_for(data: &InlineAsmData) -> Result<String, Diagnostic> {
    let arch = &*data.arch;
    let mnemonic = &*data.mnemonic;
    if arch == "x86_64" && mnemonic == "cpuid" {
        return Ok("cpuid".to_string());
    }
    let implicit_tail = (mnemonic == "call" && arch == "x86_64")
        || (mnemonic == "bl" && arch == "aarch64");
    let form_ops: &[AsmOperand] = if implicit_tail
        && matches!(data.operands.last(), Some(AsmOperand::Reg { reg: 0, .. }))
    {
        &data.operands[..data.operands.len() - 1]
    } else {
        &data.operands
    };
    let derived: Vec<&str> = form_ops
        .iter()
        .map(|op| match op {
            AsmOperand::Reg { kind, .. } => match kind {
                AsmRegKind::Reg => "reg",
                AsmRegKind::WReg => "wreg",
                AsmRegKind::VReg => "vreg",
            },
            AsmOperand::Imm { .. } => "imm",
            AsmOperand::Mem { .. } => "mem",
            AsmOperand::Sym { .. } => "sym",
            AsmOperand::Label { .. } => "label",
        })
        .collect();
    let lookup = |kinds: &[&str]| -> Option<&'static lir::asm_table::AsmInstr> {
        let forms = lir::asm_table::lookup_all(arch, mnemonic);
        forms
            .iter()
            .find(|e| e.kinds == kinds)
            .copied()
            .or_else(|| {
                if kinds.is_empty() {
                    forms.first().copied()
                } else {
                    None
                }
            })
    };
    let found = lookup(&derived).or_else(|| {
        if derived.contains(&"sym") || derived.contains(&"label") {
            let alt: Vec<&str> = derived
                .iter()
                .map(|k| if *k == "sym" || *k == "label" { "imm" } else { k })
                .collect();
            lookup(&alt)
        } else {
            None
        }
    });
    match found {
        Some(e) => Ok(e.template.to_string()),
        None => {
            let forms: Vec<&lir::asm_table::AsmInstr> =
                lir::asm_table::lookup_all(arch, mnemonic);
            let avail = if forms.is_empty() {
                "none".to_string()
            } else {
                forms
                    .iter()
                    .map(|e| format!("[{}]", e.kinds.join(", ")))
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            Err(Diagnostic::new(
                Code::E108,
                format!(
                    "inline asm: no `{mnemonic}` form for {arch} matches operands [{}]; available forms: {avail}",
                    derived.join(", ")
                ),
            ))
        }
    }
}

fn is_branch_mnemonic(mnemonic: &str) -> bool {
    matches!(
        mnemonic,
        "jmp" | "je" | "jne" | "jl" | "jge" | "jle" | "jg" | "ja" | "jae" | "jbe" | "jb"
            | "call" | "b" | "bl" | "beq" | "bne" | "blt" | "bge" | "ble" | "bgt" | "bhi"
            | "bls" | "bhs" | "blo" | "cbz" | "cbnz" | "tbz" | "tbnz"
    )
}

fn sym_value<'ctx>(cx: &FnCx<'ctx>, name: &str) -> Result<BasicMetadataValueEnum<'ctx>, Diagnostic> {
    let fv = cx.func_get(name).ok_or_else(|| {
        Diagnostic::new(
            Code::E108,
            format!("unknown function `{name}` in `sym(...)`"),
        )
    })?;
    Ok(fv.as_global_value().as_pointer_value().into())
}

pub(super) fn lower_asm_label(
    cx: &mut FnCx,
    lir: &Module,
    ins: &Instr,
    fname: &str,
) -> Result<(), Diagnostic> {
    let _ = ins;
    if cx.naked {
        if !cx.naked_asm_done {
            lower_naked_merged(cx, lir, fname)?;
            cx.naked_asm_done = true;
        }
        return Ok(());
    }
    Err(Diagnostic::new(
        Code::E108,
        "`#[RootASM]` labels are not supported yet",
    ))
}

pub(super) fn lower_asm(
    cx: &mut FnCx,
    lir: &Module,
    ins: &Instr,
    fname: &str,
) -> Result<(), Diagnostic> {
    if cx.naked {
        if !cx.naked_asm_done {
            lower_naked_merged(cx, lir, fname)?;
            cx.naked_asm_done = true;
        }
        return Ok(());
    }
    let Instr::InlineAsm(data) = ins else {
        return Err(Diagnostic::new(Code::E108, "llvm subset: not inline asm"));
    };
    let arch = &*data.arch;
    let mnemonic = &*data.mnemonic;
    let ymm_ok = has_ymm_feature(lir, fname);
    let is_cpuid = arch == "x86_64" && mnemonic == "cpuid";
    let template_raw = template_for(data)?;

    struct Out {
        dst: Local,
        ty: Ty,
    }
    let mut outs: Vec<Out> = Vec::new();
    let mut constraints: Vec<String> = Vec::new();
    let mut in_tys: Vec<BasicTypeEnum> = Vec::new();
    let mut in_args: Vec<BasicMetadataValueEnum> = Vec::new();
    let mut llvm_num: Vec<usize> = Vec::with_capacity(data.operands.len());
    let mut n_in = 0usize;
    for op in &data.operands {
        if let AsmOperand::Reg { reg, kind, .. } = op {
            let (name, _) = if is_cpuid {
                reg_name(arch, AsmRegKind::WReg, *reg)?
            } else {
                reg_name(arch, *kind, *reg)?
            };
            constraints.push(format!("={{{name}}}"));
            let ty = if is_cpuid {
                Ty::I32
            } else {
                reg_name(arch, *kind, *reg)?.1
            };
            outs.push(Out {
                dst: match op {
                    AsmOperand::Reg { out, .. } => *out,
                    _ => unreachable!(),
                },
                ty,
            });
        }
    }
    let n_out = outs.len();
    let mut out_pos = 0usize;
    for op in &data.operands {
        match op {
            AsmOperand::Reg { src, kind, reg, .. } => {
                let ty = if is_cpuid {
                    Ty::I32
                } else {
                    reg_name(arch, *kind, *reg)?.1
                };
                constraints.push(out_pos.to_string());
                llvm_num.push(out_pos);
                out_pos += 1;
                n_in += 1;
                let v = load_as(cx, *src, ty, ymm_ok)?;
                in_tys.push(ty_of(cx, ty));
                in_args.push(v.into());
            }
            AsmOperand::Imm { src } => {
                let v = const_imm(lir, fname, *src).ok_or_else(|| {
                    Diagnostic::new(
                        Code::E108,
                        format!(
                            "inline asm: immediate operand of `{mnemonic}` must be a compile-time constant"
                        ),
                    )
                })?;
                constraints.push("i".to_string());
                llvm_num.push(n_out + n_in);
                n_in += 1;
                in_tys.push(cx.context.i64_type().into());
                in_args.push(
                    cx.context
                        .i64_type()
                        .const_int(v as u64, v < 0)
                        .into(),
                );
            }
            AsmOperand::Mem { addr } => {
                constraints.push("r".to_string());
                llvm_num.push(n_out + n_in);
                n_in += 1;
                let v = load(cx, *addr)?;
                in_tys.push(cx.context.i64_type().into());
                in_args.push(v.into());
            }
            AsmOperand::Sym { name } => {
                let v = sym_value(cx, name)?;
                constraints.push("s".to_string());
                llvm_num.push(n_out + n_in);
                n_in += 1;
                in_tys.push(
                    cx.context
                        .ptr_type(inkwell::AddressSpace::default())
                        .into(),
                );
                in_args.push(v);
            }
            AsmOperand::Label { .. } => {
                llvm_num.push(0);
            }
        }
    }

    let mut template = template_raw;
    for i in (0..data.operands.len()).rev() {
        let num = llvm_num[i];
        match &data.operands[i] {
            AsmOperand::Label { name } => {
                template = template.replace(&format!("${{{i}}}"), &format!(".L{name}"));
                template = template.replace(&format!("{{{i}}}"), &format!(".L{name}"));
            }
            _ => {
                let repl = if matches!(&data.operands[i], AsmOperand::Sym { .. })
                    && is_branch_mnemonic(mnemonic)
                {
                    format!("${{{num}:c}}")
                } else {
                    format!("${num}")
                };
                template = template.replace(&format!("${{{i}}}"), &repl);
                template = template.replace(&format!("{{{i}}}"), &repl);
            }
        }
    }

    let in_mds: Vec<BasicMetadataTypeEnum> = in_tys.iter().map(|t| (*t).into()).collect();
    let in_tys_slice = &in_mds[..];
    let fn_ty = match outs.len() {
        0 => cx.context.void_type().fn_type(in_tys_slice, false),
        1 => match outs[0].ty {
            Ty::I64 => cx.context.i64_type().fn_type(in_tys_slice, false),
            Ty::I32 => cx.context.i32_type().fn_type(in_tys_slice, false),
            Ty::Vec128 => cx.context.i8_type().vec_type(16).fn_type(in_tys_slice, false),
            Ty::Vec256 => cx.context.i8_type().vec_type(32).fn_type(in_tys_slice, false),
        },
        _ => {
            let fields: Vec<BasicTypeEnum> = outs.iter().map(|o| ty_of(cx, o.ty)).collect();
            cx.context.struct_type(&fields, false).fn_type(in_tys_slice, false)
        }
    };
    let asm = cx.context.create_inline_asm(
        fn_ty,
        template,
        constraints.join(","),
        true,
        false,
        None,
        false,
    );
    let site = cx
        .builder
        .build_indirect_call(fn_ty, asm, &in_args, "asm")
        .map_err(err)?;
    if outs.is_empty() {
        return Ok(());
    }
    let result = site.try_as_basic_value().unwrap_basic();
    for (j, o) in outs.iter().enumerate() {
        let raw: BasicValueEnum = if outs.len() == 1 {
            result
        } else {
            cx.builder
                .build_extract_value(result.into_struct_value(), j as u32, "asmo")
                .map_err(err)?
                .into()
        };
        let stored: BasicValueEnum = match o.ty {
            Ty::I32 => cx
                .builder
                .build_int_z_extend(raw.into_int_value(), cx.context.i64_type(), "asmz")
                .map_err(err)?
                .into(),
            Ty::I64 => raw,
            Ty::Vec128 => match cx.ftypes.get(o.dst as usize) {
                Some(LirType::Vec4i) => cx
                    .builder
                    .build_bit_cast(raw, cx.context.i32_type().vec_type(4), "asmc")
                    .map_err(err)?
                    .into(),
                Some(LirType::Vec4f) => cx
                    .builder
                    .build_bit_cast(raw, cx.context.f32_type().vec_type(4), "asmc")
                    .map_err(err)?
                    .into(),
                _ => {
                    let v2 = cx
                        .builder
                        .build_bit_cast(raw, cx.context.i64_type().vec_type(2), "asmc")
                        .map_err(err)?
                        .into_vector_value();
                    cx.builder
                        .build_extract_element(v2, cx.context.i32_type().const_int(0, false), "asmlo")
                        .map_err(err)?
                        .into()
                }
            },
            Ty::Vec256 => {
                if !ymm_ok {
                    return Err(Diagnostic::new(
                        Code::E108,
                        "inline asm: ymm register output needs a 256-bit local, which LIR vector locals (128-bit) cannot hold",
                    ));
                }
                match cx.ftypes.get(o.dst as usize) {
                    Some(LirType::Vec4i) | Some(LirType::Vec4f) => {
                        let rawv = raw.into_vector_value();
                        let mut low = cx.context.i8_type().vec_type(16).const_zero();
                        for i in 0..16u64 {
                            let idx = cx.context.i32_type().const_int(i, false);
                            let elem = cx
                                .builder
                                .build_extract_element(rawv, idx, "asmlo")
                                .map_err(err)?;
                            low = cx
                                .builder
                                .build_insert_element(low, elem, idx, "asmc")
                                .map_err(err)?;
                        }
                        let lowv: BasicValueEnum = low.into();
                        if matches!(cx.ftypes.get(o.dst as usize), Some(LirType::Vec4i)) {
                            cx.builder
                                .build_bit_cast(lowv, cx.context.i32_type().vec_type(4), "asmc")
                                .map_err(err)?
                                .into()
                        } else {
                            cx.builder
                                .build_bit_cast(lowv, cx.context.f32_type().vec_type(4), "asmc")
                                .map_err(err)?
                                .into()
                        }
                    }
                    _ => {
                        let v2 = cx
                            .builder
                            .build_bit_cast(raw, cx.context.i64_type().vec_type(4), "asmc")
                            .map_err(err)?
                            .into_vector_value();
                        cx.builder
                            .build_extract_element(v2, cx.context.i32_type().const_int(0, false), "asmlo")
                            .map_err(err)?
                            .into()
                    }
                }
            }
        };
        store(cx, o.dst, stored)?;
    }
    Ok(())
}

fn lower_naked_merged(cx: &mut FnCx, lir: &Module, fname: &str) -> Result<(), Diagnostic> {
    enum Item<'a> {
        Asm(&'a InlineAsmData),
        Label(&'a str),
    }
    let f = &lir.functions[lir.fn_index[fname]];
    let mut items: Vec<Item> = Vec::new();
    for block in &f.blocks {
        for ins in &block.instrs {
            match ins {
                Instr::InlineAsm(data) => items.push(Item::Asm(data)),
                Instr::AsmLabel { name, .. } => items.push(Item::Label(name)),
                _ => {}
            }
        }
    }
    let ymm_ok = has_ymm_feature(lir, fname);
    let n_out_total: usize = items
        .iter()
        .map(|it| match it {
            Item::Asm(data) => data
                .operands
                .iter()
                .filter(|op| matches!(op, AsmOperand::Reg { .. }))
                .count(),
            Item::Label(_) => 0,
        })
        .sum();
    let mut out_constraints: Vec<String> = Vec::new();
    let mut out_tys: Vec<Ty> = Vec::new();
    let mut in_constraints: Vec<String> = Vec::new();
    let mut in_tys: Vec<BasicTypeEnum> = Vec::new();
    let mut in_args: Vec<BasicMetadataValueEnum> = Vec::new();
    let mut def_out: BTreeMap<Local, usize> = BTreeMap::new();
    let mut lines: Vec<String> = Vec::new();
    let mut input_pos = 0usize;
    let mut out_pos = 0usize;
    for item in &items {
        match item {
            Item::Label(name) => lines.push(format!(".L{name}:")),
            Item::Asm(data) => {
                let arch = &*data.arch;
                let mnemonic = &*data.mnemonic;
                let is_cpuid = arch == "x86_64" && mnemonic == "cpuid";
                let mut template = template_for(data)?;
                let mut nums: Vec<Option<usize>> = Vec::with_capacity(data.operands.len());
                for op in &data.operands {
                    match op {
                        AsmOperand::Reg { reg, kind, src, out, .. } => {
                            let (name, ty) = if is_cpuid {
                                reg_name(arch, AsmRegKind::WReg, *reg)?
                            } else {
                                reg_name(arch, *kind, *reg)?
                            };
                            out_constraints.push(format!("={{{name}}}"));
                            out_tys.push(ty);
                            nums.push(Some(out_pos));
                            def_out.insert(*out, out_pos);
                            in_constraints.push(out_pos.to_string());
                            out_pos += 1;
                            input_pos += 1;
                            let v = load_as(cx, *src, ty, ymm_ok)?;
                            in_tys.push(ty_of(cx, ty));
                            in_args.push(v.into());
                        }
                        AsmOperand::Imm { src } => {
                            let v = const_imm(lir, fname, *src).ok_or_else(|| {
                                Diagnostic::new(
                                    Code::E108,
                                    format!(
                                        "inline asm: immediate operand of `{mnemonic}` must be a compile-time constant"
                                    ),
                                )
                            })?;
                            in_constraints.push("i".to_string());
                            nums.push(Some(n_out_total + input_pos));
                            input_pos += 1;
                            in_tys.push(cx.context.i64_type().into());
                            in_args.push(
                                cx.context
                                    .i64_type()
                                    .const_int(v as u64, v < 0)
                                    .into(),
                            );
                        }
                        AsmOperand::Sym { name } => {
                            let v = sym_value(cx, name)?;
                            in_constraints.push("s".to_string());
                            nums.push(Some(n_out_total + input_pos));
                            input_pos += 1;
                            in_tys.push(
                                cx.context
                                    .ptr_type(inkwell::AddressSpace::default())
                                    .into(),
                            );
                            in_args.push(v);
                        }
                        AsmOperand::Mem { addr } => {
                            let d = def_out.get(addr).copied().ok_or_else(|| {
                                Diagnostic::new(
                                    Code::E108,
                                    "`#[RootASM]` mem(...) address must be produced by an asm instruction in the same function",
                                )
                            })?;
                            nums.push(Some(d));
                        }
                        AsmOperand::Label { .. } => {
                            nums.push(None);
                        }
                    }
                }
                for i in (0..data.operands.len()).rev() {
                    match &data.operands[i] {
                        AsmOperand::Label { name } => {
                            template = template.replace(&format!("${{{i}}}"), &format!(".L{name}"));
                            template = template.replace(&format!("{{{i}}}"), &format!(".L{name}"));
                        }
                        AsmOperand::Mem { .. } => {
                            let d = nums[i].unwrap();
                            let expr = if arch == "aarch64" {
                                format!("[${d}]")
                            } else {
                                format!("(${d})")
                            };
                            template = template.replace(&format!("({{{i}}})"), &expr);
                            template = template.replace(&format!("[{{{i}}}]"), &expr);
                            template = template.replace(&format!("${{{i}}}"), &expr);
                            template = template.replace(&format!("{{{i}}}"), &expr);
                        }
                        _ => {
                            let num = nums[i].unwrap();
                            let repl = if matches!(&data.operands[i], AsmOperand::Sym { .. })
                                && is_branch_mnemonic(mnemonic)
                            {
                                format!("${{{num}:c}}")
                            } else {
                                format!("${num}")
                            };
                            template = template.replace(&format!("${{{i}}}"), &repl);
                            template = template.replace(&format!("{{{i}}}"), &repl);
                        }
                    }
                }
                lines.push(template);
            }
        }
    }
    let mut constraints = out_constraints;
    constraints.extend(in_constraints);
    let in_mds: Vec<BasicMetadataTypeEnum> = in_tys.iter().map(|t| (*t).into()).collect();
    let in_tys_slice = &in_mds[..];
    let fn_ty = match out_tys.len() {
        0 => cx.context.void_type().fn_type(in_tys_slice, false),
        1 => match out_tys[0] {
            Ty::I64 => cx.context.i64_type().fn_type(in_tys_slice, false),
            Ty::I32 => cx.context.i32_type().fn_type(in_tys_slice, false),
            Ty::Vec128 => cx.context.i8_type().vec_type(16).fn_type(in_tys_slice, false),
            Ty::Vec256 => cx.context.i8_type().vec_type(32).fn_type(in_tys_slice, false),
        },
        _ => {
            let fields: Vec<BasicTypeEnum> = out_tys.iter().map(|o| ty_of(cx, *o)).collect();
            cx.context.struct_type(&fields, false).fn_type(in_tys_slice, false)
        }
    };
    let asm = cx.context.create_inline_asm(
        fn_ty,
        lines.join("\n"),
        constraints.join(","),
        true,
        false,
        None,
        false,
    );
    cx.builder
        .build_indirect_call(fn_ty, asm, &in_args, "asm")
        .map_err(err)?;
    Ok(())
}

#!/usr/bin/env python3
import pathlib
import re
import sys

ALLOWED_KINDS = {"reg", "wreg", "vreg", "imm", "mem"}
X86_BRANCHES = {
    "jmp", "call", "je", "jne", "jl", "jge", "jle", "jg", "ja", "jb", "jae", "jbe",
}
MNEMONIC_RE = re.compile(r"[a-z][a-z0-9_]*")
PLACEHOLDER_RE = re.compile(r"\{(\d+)\}")

# TSV rows: arch, mnemonic, comma-separated operand kinds, template.
# Author order is preserved in both generated files.
TSV = """# x86_64 general-purpose data transfer
x86_64	mov	reg,reg	movq {1}, {0}
x86_64	mov	reg,imm	movq ${1}, {0}
x86_64	movzx	reg,reg	movzbq {1}, {0}
x86_64	movsx	reg,reg	movsbq {1}, {0}
x86_64	lea	reg,mem	leaq ({1}), {0}
x86_64	push	reg	pushq {0}
x86_64	push	imm	pushq ${0}
x86_64	pop	reg	popq {0}
x86_64	xchg	reg,reg	xchgq {1}, {0}
x86_64	bswap	reg	bswapq {0}
# x86_64 arithmetic, logic, and shifts
x86_64	add	reg,reg	addq {1}, {0}
x86_64	add	reg,imm	addq ${1}, {0}
x86_64	adc	reg,reg	adcq {1}, {0}
x86_64	sub	reg,reg	subq {1}, {0}
x86_64	sub	reg,imm	subq ${1}, {0}
x86_64	sbb	reg,reg	sbbq {1}, {0}
x86_64	cmp	reg,reg	cmpq {1}, {0}
x86_64	cmp	reg,imm	cmpq ${1}, {0}
x86_64	and	reg,reg	andq {1}, {0}
x86_64	and	reg,imm	andq ${1}, {0}
x86_64	or	reg,reg	orq {1}, {0}
x86_64	or	reg,imm	orq ${1}, {0}
x86_64	xor	reg,reg	xorq {1}, {0}
x86_64	xor	reg,imm	xorq ${1}, {0}
x86_64	test	reg,reg	testq {1}, {0}
x86_64	test	reg,imm	testq ${1}, {0}
x86_64	not	reg	notq {0}
x86_64	neg	reg	negq {0}
x86_64	inc	reg	incq {0}
x86_64	dec	reg	decq {0}
x86_64	shl	reg,imm	shlq ${1}, {0}
x86_64	shr	reg,imm	shrq ${1}, {0}
x86_64	sar	reg,imm	sarq ${1}, {0}
x86_64	rol	reg,imm	rolq ${1}, {0}
x86_64	ror	reg,imm	rorq ${1}, {0}
x86_64	mul	reg	mulq {0}
x86_64	imul	reg	imulq {0}
x86_64	imul	reg,reg	imulq {1}, {0}
x86_64	imul	reg,reg,imm	imulq ${2}, {1}, {0}
x86_64	div	reg	divq {0}
x86_64	idiv	reg	idivq {0}
x86_64	cbw		cbw
x86_64	cwde		cwde
x86_64	cdqe		cdqe
x86_64	cwd		cwd
x86_64	cdq		cdq
x86_64	cqo		cqo
# x86_64 branches; imm is the target address
x86_64	jmp	imm	jmp {0}
x86_64	call	imm	call {0}
x86_64	ret		ret
x86_64	je	imm	je {0}
x86_64	jne	imm	jne {0}
x86_64	jl	imm	jl {0}
x86_64	jge	imm	jge {0}
x86_64	jle	imm	jle {0}
x86_64	jg	imm	jg {0}
x86_64	ja	imm	ja {0}
x86_64	jb	imm	jb {0}
x86_64	jae	imm	jae {0}
x86_64	jbe	imm	jbe {0}
# x86_64 conditional moves
x86_64	cmove	reg,reg	cmoveq {1}, {0}
x86_64	cmovne	reg,reg	cmovneq {1}, {0}
x86_64	cmovl	reg,reg	cmovlq {1}, {0}
x86_64	cmovge	reg,reg	cmovgeq {1}, {0}
x86_64	cmovle	reg,reg	cmovleq {1}, {0}
x86_64	cmovg	reg,reg	cmovgq {1}, {0}
x86_64	cmova	reg,reg	cmovaq {1}, {0}
x86_64	cmovb	reg,reg	cmovbq {1}, {0}
x86_64	cmovae	reg,reg	cmovaeq {1}, {0}
x86_64	cmovbe	reg,reg	cmovbeq {1}, {0}
# x86_64 set on condition; the operand is the low byte of the register
x86_64	setb	reg	setb {0}
x86_64	sete	reg	sete {0}
x86_64	setne	reg	setne {0}
x86_64	setl	reg	setl {0}
x86_64	setge	reg	setge {0}
x86_64	setle	reg	setle {0}
x86_64	setg	reg	setg {0}
x86_64	seta	reg	seta {0}
x86_64	setae	reg	setae {0}
x86_64	setbe	reg	setbe {0}
# x86_64 bit operations and system instructions
x86_64	bt	reg,reg	btq {1}, {0}
x86_64	bts	reg,reg	btsq {1}, {0}
x86_64	btr	reg,reg	btrq {1}, {0}
x86_64	popcnt	reg,reg	popcntq {1}, {0}
x86_64	lzcnt	reg,reg	lzcntq {1}, {0}
x86_64	tzcnt	reg,reg	tzcntq {1}, {0}
x86_64	cpuid		cpuid
x86_64	xgetbv		xgetbv
x86_64	rdtsc		rdtsc
x86_64	rdtscp		rdtscp
x86_64	syscall		syscall
x86_64	sysret		sysret
x86_64	iretq		iretq
x86_64	int3		int3
x86_64	ud2		ud2
x86_64	lgdt	mem	lgdt ({0})
x86_64	lidt	mem	lidt ({0})
x86_64	sgdt	mem	sgdt ({0})
x86_64	sidt	mem	sidt ({0})
x86_64	invlpg	mem	invlpg ({0})
x86_64	swapgs		swapgs
x86_64	cli		cli
x86_64	sti		sti
x86_64	hlt		hlt
x86_64	nop		nop
x86_64	mfence		mfence
x86_64	lfence		lfence
x86_64	sfence		sfence
x86_64	cmpxchg	reg,reg	cmpxchgq {1}, {0}
x86_64	xadd	reg,reg	xaddq {1}, {0}
# x86_64 string operations; operands are implicit
x86_64	movsb		movsb
x86_64	stosb		stosb
x86_64	lodsb		lodsb
x86_64	scasb		scasb
x86_64	cmpsb		cmpsb
x86_64	rep_movsb		rep movsb
x86_64	rep_stosb		rep stosb
# x86_64 SSE2
x86_64	movaps	vreg,vreg	movaps {1}, {0}
x86_64	movapd	vreg,vreg	movapd {1}, {0}
x86_64	movups	vreg,vreg	movups {1}, {0}
x86_64	movupd	vreg,vreg	movupd {1}, {0}
x86_64	movdqa	vreg,vreg	movdqa {1}, {0}
x86_64	movdqu	vreg,vreg	movdqu {1}, {0}
x86_64	pxor	vreg,vreg	pxor {1}, {0}
x86_64	paddb	vreg,vreg	paddb {1}, {0}
x86_64	paddw	vreg,vreg	paddw {1}, {0}
x86_64	paddd	vreg,vreg	paddd {1}, {0}
x86_64	paddq	vreg,vreg	paddq {1}, {0}
x86_64	psubb	vreg,vreg	psubb {1}, {0}
x86_64	psubw	vreg,vreg	psubw {1}, {0}
x86_64	psubd	vreg,vreg	psubd {1}, {0}
x86_64	psubq	vreg,vreg	psubq {1}, {0}
x86_64	pmullw	vreg,vreg	pmullw {1}, {0}
x86_64	pmuludq	vreg,vreg	pmuludq {1}, {0}
x86_64	pand	vreg,vreg	pand {1}, {0}
x86_64	pandn	vreg,vreg	pandn {1}, {0}
x86_64	por	vreg,vreg	por {1}, {0}
x86_64	pcmpeqb	vreg,vreg	pcmpeqb {1}, {0}
x86_64	pcmpeqw	vreg,vreg	pcmpeqw {1}, {0}
x86_64	pcmpeqd	vreg,vreg	pcmpeqd {1}, {0}
x86_64	pmovmskb	reg,vreg	pmovmskb {1}, {0}
x86_64	movmskps	reg,vreg	movmskps {1}, {0}
x86_64	movmskpd	reg,vreg	movmskpd {1}, {0}
x86_64	cvtsi2sd	vreg,reg	cvtsi2sdq {1}, {0}
x86_64	cvtsi2ss	vreg,reg	cvtsi2ssq {1}, {0}
x86_64	cvttsd2si	reg,vreg	cvttsd2siq {1}, {0}
x86_64	cvttss2si	reg,vreg	cvttss2siq {1}, {0}
x86_64	cvtsd2ss	vreg,vreg	cvtsd2ss {1}, {0}
x86_64	cvtss2sd	vreg,vreg	cvtss2sd {1}, {0}
x86_64	aesenc	vreg,vreg	aesenc {1}, {0}
x86_64	aesdec	vreg,vreg	aesdec {1}, {0}
x86_64	aesimc	vreg,vreg	aesimc {1}, {0}
x86_64	crc32	reg,reg	crc32q {1}, {0}
# x86_64 AVX starter set; three-operand forms are dst, src1, src2
x86_64	vzeroupper		vzeroupper
x86_64	vmovdqu	vreg,vreg	vmovdqu {1}, {0}
x86_64	vmovups	vreg,vreg	vmovups {1}, {0}
x86_64	vpxor	vreg,vreg,vreg	vpxor {2}, {1}, {0}
x86_64	vpaddb	vreg,vreg,vreg	vpaddb {2}, {1}, {0}
x86_64	vpaddw	vreg,vreg,vreg	vpaddw {2}, {1}, {0}
x86_64	vpaddd	vreg,vreg,vreg	vpaddd {2}, {1}, {0}
x86_64	vpaddq	vreg,vreg,vreg	vpaddq {2}, {1}, {0}
x86_64	vpor	vreg,vreg,vreg	vpor {2}, {1}, {0}
x86_64	vpand	vreg,vreg,vreg	vpand {2}, {1}, {0}
x86_64	vperm2f128	vreg,vreg,vreg,imm	vperm2f128 ${3}, {2}, {1}, {0}
x86_64	vbroadcastss	vreg,vreg	vbroadcastss {1}, {0}
x86_64	vextractf128	vreg,vreg,imm	vextractf128 ${2}, {1}, {0}
x86_64	vinsertf128	vreg,vreg,vreg,imm	vinsertf128 ${3}, {2}, {1}, {0}
# aarch64 moves and data processing
aarch64	mov	reg,imm	mov {0}, {1}
aarch64	mov	reg,reg	mov {0}, {1}
aarch64	add	reg,reg,reg	add {0}, {1}, {2}
aarch64	add	reg,reg,imm	add {0}, {1}, {2}
aarch64	adds	reg,reg,reg	adds {0}, {1}, {2}
aarch64	sub	reg,reg,reg	sub {0}, {1}, {2}
aarch64	sub	reg,reg,imm	sub {0}, {1}, {2}
aarch64	subs	reg,reg,reg	subs {0}, {1}, {2}
aarch64	cmp	reg,reg	cmp {1}, {0}
aarch64	cmn	reg,reg	cmn {1}, {0}
aarch64	and	reg,reg,reg	and {0}, {1}, {2}
aarch64	and	reg,reg,imm	and {0}, {1}, {2}
aarch64	ands	reg,reg,reg	ands {0}, {1}, {2}
aarch64	orr	reg,reg,reg	orr {0}, {1}, {2}
aarch64	orr	reg,reg,imm	orr {0}, {1}, {2}
aarch64	eor	reg,reg,reg	eor {0}, {1}, {2}
aarch64	eor	reg,reg,imm	eor {0}, {1}, {2}
aarch64	bic	reg,reg,reg	bic {0}, {1}, {2}
aarch64	orn	reg,reg,reg	orn {0}, {1}, {2}
aarch64	bics	reg,reg,reg	bics {0}, {1}, {2}
aarch64	lsl	reg,reg,reg	lsl {0}, {1}, {2}
aarch64	lsr	reg,reg,reg	lsr {0}, {1}, {2}
aarch64	asr	reg,reg,reg	asr {0}, {1}, {2}
aarch64	ror	reg,reg,reg	ror {0}, {1}, {2}
aarch64	mul	reg,reg,reg	mul {0}, {1}, {2}
aarch64	madd	reg,reg,reg,reg	madd {0}, {1}, {2}, {3}
aarch64	msub	reg,reg,reg,reg	msub {0}, {1}, {2}, {3}
aarch64	udiv	reg,reg,reg	udiv {0}, {1}, {2}
aarch64	sdiv	reg,reg,reg	sdiv {0}, {1}, {2}
aarch64	rev	reg,reg	rev {0}, {1}
aarch64	rev16	reg,reg	rev16 {0}, {1}
aarch64	rev32	reg,reg	rev32 {0}, {1}
aarch64	clz	reg,reg	clz {0}, {1}
aarch64	cls	reg,reg	cls {0}, {1}
aarch64	rbit	reg,reg	rbit {0}, {1}
aarch64	smin	vreg,vreg,vreg	smin {0}.16b, {1}.16b, {2}.16b
aarch64	smax	vreg,vreg,vreg	smax {0}.16b, {1}.16b, {2}.16b
aarch64	umin	vreg,vreg,vreg	umin {0}.16b, {1}.16b, {2}.16b
aarch64	umax	vreg,vreg,vreg	umax {0}.16b, {1}.16b, {2}.16b
aarch64	ccmp	reg,reg,imm,imm	ccmp {0}, {1}, {2}, {3}
aarch64	csel	reg,reg,reg,imm	csel {0}, {1}, {2}, {3}
aarch64	csinc	reg,reg,reg,imm	csinc {0}, {1}, {2}, {3}
aarch64	csinv	reg,reg,reg,imm	csinv {0}, {1}, {2}, {3}
aarch64	csneg	reg,reg,reg,imm	csneg {0}, {1}, {2}, {3}
aarch64	cset	reg,imm	cset {0}, {1}
aarch64	csetm	reg,imm	csetm {0}, {1}
# aarch64 32-bit forms; the catalog name carries the w suffix
aarch64	movw	wreg,imm	mov {0}, {1}
aarch64	addw	wreg,wreg,wreg	add {0}, {1}, {2}
aarch64	subw	wreg,wreg,wreg	sub {0}, {1}, {2}
aarch64	cmpw	wreg,wreg	cmp {1}, {0}
aarch64	andw	wreg,wreg,wreg	and {0}, {1}, {2}
aarch64	orrw	wreg,wreg,wreg	orr {0}, {1}, {2}
aarch64	eorw	wreg,wreg,wreg	eor {0}, {1}, {2}
aarch64	mulw	wreg,wreg,wreg	mul {0}, {1}, {2}
# aarch64 addressing and load/store; mem is the address register
aarch64	adr	reg,imm	adr {0}, {1}
aarch64	adrp	reg,imm	adrp {0}, {1}
aarch64	ldr	reg,mem	ldr {0}, [{1}]
aarch64	str	reg,mem	str {0}, [{1}]
aarch64	ldrb	reg,mem	ldrb {0}, [{1}]
aarch64	strb	reg,mem	strb {0}, [{1}]
aarch64	ldrh	reg,mem	ldrh {0}, [{1}]
aarch64	strh	reg,mem	strh {0}, [{1}]
aarch64	ldrsw	reg,mem	ldrsw {0}, [{1}]
aarch64	prfm	imm,mem	prfm {0}, [{1}]
# aarch64 branches
aarch64	b	imm	b {0}
aarch64	bl	imm	bl {0}
aarch64	br	reg	br {0}
aarch64	blr	reg	blr {0}
aarch64	ret		ret
aarch64	cbz	reg,imm	cbz {0}, {1}
aarch64	cbnz	reg,imm	cbnz {0}, {1}
aarch64	tbz	reg,imm,imm	tbz {0}, {1}, {2}
aarch64	tbnz	reg,imm,imm	tbnz {0}, {1}, {2}
aarch64	beq	imm	b.eq {0}
aarch64	bne	imm	b.ne {0}
aarch64	blt	imm	b.lt {0}
aarch64	bge	imm	b.ge {0}
aarch64	ble	imm	b.le {0}
aarch64	bgt	imm	b.gt {0}
aarch64	bhi	imm	b.hi {0}
aarch64	bls	imm	b.ls {0}
aarch64	bhs	imm	b.cs {0}
aarch64	blo	imm	b.cc {0}
# aarch64 exceptions, hints, and TLB maintenance
aarch64	svc	imm	svc {0}
aarch64	brk	imm	brk {0}
aarch64	nop		nop
aarch64	yield		yield
aarch64	wfi		wfi
aarch64	wfe		wfe
aarch64	eret		eret
aarch64	sev		sev
aarch64	tlbi_vmalle1is		tlbi vmalle1is
aarch64	tlbi_vaae1is	reg	tlbi vaae1is, {0}
# aarch64 CRC32
aarch64	crc32b	wreg,wreg,wreg	crc32b {0}, {1}, {2}
aarch64	crc32h	wreg,wreg,wreg	crc32h {0}, {1}, {2}
aarch64	crc32w	wreg,wreg,wreg	crc32w {0}, {1}, {2}
aarch64	crc32x	wreg,wreg,reg	crc32x {0}, {1}, {2}
aarch64	crc32cb	wreg,wreg,wreg	crc32cb {0}, {1}, {2}
aarch64	crc32ch	wreg,wreg,wreg	crc32ch {0}, {1}, {2}
aarch64	crc32cw	wreg,wreg,wreg	crc32cw {0}, {1}, {2}
aarch64	crc32cx	wreg,wreg,reg	crc32cx {0}, {1}, {2}
# aarch64 NEON crypto and the one NEON data instruction
aarch64	aesd	vreg,vreg	aesd {0}.16b, {1}.16b
aarch64	aese	vreg,vreg	aese {0}.16b, {1}.16b
aarch64	aesimc	vreg,vreg	aesimc {0}.16b, {1}.16b
aarch64	aesmc	vreg,vreg	aesmc {0}.16b, {1}.16b
aarch64	dup	vreg,reg	dup {0}.2d, {1}
# aarch64 scalar floating point; scalar registers share the V namespace
aarch64	fadd	vreg,vreg,vreg	fadd {0}, {1}, {2}
aarch64	fsub	vreg,vreg,vreg	fsub {0}, {1}, {2}
aarch64	fmul	vreg,vreg,vreg	fmul {0}, {1}, {2}
aarch64	fdiv	vreg,vreg,vreg	fdiv {0}, {1}, {2}
aarch64	fmax	vreg,vreg,vreg	fmax {0}, {1}, {2}
aarch64	fmin	vreg,vreg,vreg	fmin {0}, {1}, {2}
aarch64	scvtf	vreg,reg	scvtf {0}, {1}
aarch64	ucvtf	vreg,reg	ucvtf {0}, {1}
aarch64	fcvtzs	reg,vreg	fcvtzs {0}, {1}
aarch64	fcvtzu	reg,vreg	fcvtzu {0}, {1}
"""


def parse_rows():
    rows = []
    seen = set()
    for lineno, line in enumerate(TSV.splitlines(), 1):
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        parts = line.split("	")
        if len(parts) != 4:
            parts = line.split(None, 3)
        if len(parts) != 4:
            sys.exit(f"line {lineno}: expected 4 TSV fields: {line!r}")
        arch, mnemonic, kinds_field, template = parts
        kinds = [k for k in kinds_field.split(",") if k]
        if arch not in ("x86_64", "aarch64"):
            sys.exit(f"line {lineno}: unknown arch {arch!r}")
        if not MNEMONIC_RE.fullmatch(mnemonic):
            sys.exit(f"line {lineno}: bad mnemonic {mnemonic!r}")
        form = (arch, mnemonic, tuple(kinds))
        if form in seen:
            sys.exit(f"line {lineno}: duplicate form {arch} {mnemonic} {kinds}")
        seen.add(form)
        for kind in kinds:
            if kind not in ALLOWED_KINDS:
                sys.exit(f"line {lineno}: unknown kind {kind!r}")
        if not template.isascii():
            sys.exit(f"line {lineno}: non-ASCII template")
        placeholders = [int(p) for p in PLACEHOLDER_RE.findall(template)]
        if sorted(set(placeholders)) != list(range(len(kinds))):
            sys.exit(
                f"line {lineno}: placeholders {placeholders} do not cover "
                f"{len(kinds)} kinds in {template!r}"
            )
        for index, kind in enumerate(kinds):
            is_x86_branch = arch == "x86_64" and mnemonic in X86_BRANCHES
            if (
                arch == "x86_64"
                and kind == "imm"
                and not is_x86_branch
                and f"${{{index}}}" not in template
            ):
                sys.exit(f"line {lineno}: x86_64 imm {index} must be written ${{{index}}}")
            if arch == "x86_64" and kind == "mem" and f"({{{index}}})" not in template:
                sys.exit(f"line {lineno}: x86_64 mem {index} must be written ({{{index}}})")
            if arch == "aarch64" and kind == "mem" and f"[{{{index}}}]" not in template:
                sys.exit(f"line {lineno}: aarch64 mem {index} must be written [{{{index}}}]")
        rows.append(
            {"arch": arch, "mnemonic": mnemonic, "kinds": kinds, "template": template}
        )
    return rows


def rust_str(value):
    return '"' + value.replace("\\", "\\\\").replace('"', '\\"') + '"'


def kinds_rust(kinds):
    if not kinds:
        return "&[]"
    inner = ", ".join(rust_str(k) for k in kinds)
    return f"&[{inner}]"


def emit_lir(rows):
    lines = [
        "// generated by tools/asm-table-gen.py - do not edit",
        "//",
        "// Template conventions: {0}, {1}, ... refer to source operands in order.",
        "// x86_64 templates use AT&T syntax; an immediate operand is written ${i}",
        "// (branch target immediates are written {i} with no dollar prefix) and a",
        "// mem operand is written ({i}). aarch64 templates use ARM syntax and",
        "// a mem operand is written [{i}]. Lowering substitutes {i} with $i for both",
        "// targets after the template is selected.",
        "",
        "pub struct AsmInstr {",
        "    pub arch: &'static str,",
        "    pub mnemonic: &'static str,",
        "    pub kinds: &'static [&'static str],",
        "    pub template: &'static str,",
        "}",
        "",
        "pub static ASM_INSTRUCTIONS: &[AsmInstr] = &[",
    ]
    for row in rows:
        lines.append(
            f"    AsmInstr {{ arch: {rust_str(row['arch'])}, "
            f"mnemonic: {rust_str(row['mnemonic'])}, "
            f"kinds: {kinds_rust(row['kinds'])}, "
            f"template: {rust_str(row['template'])} }},"
        )
    lines.extend(
        [
            "];",
            "",
            "pub fn lookup(arch: &str, mnemonic: &str) -> Option<&'static AsmInstr> {",
            "    ASM_INSTRUCTIONS",
            "        .iter()",
            "        .find(|instr| instr.arch == arch && instr.mnemonic == mnemonic)",
            "}",
            "",
            "pub fn lookup_all(arch: &str, mnemonic: &str) -> Vec<&'static AsmInstr> {",
            "    ASM_INSTRUCTIONS",
            "        .iter()",
            "        .filter(|instr| instr.arch == arch && instr.mnemonic == mnemonic)",
            "        .collect()",
            "}",
        ]
    )
    return "\n".join(lines)


def emit_frontend(rows):
    lines = [
        "// generated by tools/asm-table-gen.py - do not edit",
        "",
        "pub struct AsmMethodInfo {",
        "    pub name: &'static str,",
        "    pub kinds: &'static [&'static str],",
        "}",
        "",
        "pub struct AsmCatalogInfo {",
        "    pub arch: &'static str,",
        "    pub catalog: &'static str,",
        "    pub reg_enum: &'static str,",
        "    pub methods: &'static [AsmMethodInfo],",
        "}",
        "",
        "pub static ASM_CATALOGS: &[AsmCatalogInfo] = &[",
    ]
    catalogs = [("x86_64", "X86Asm"), ("aarch64", "A64Asm")]
    for arch, catalog in catalogs:
        lines.append("    AsmCatalogInfo {")
        lines.append(f"        arch: {rust_str(arch)},")
        lines.append(f"        catalog: {rust_str(catalog)},")
        lines.append(f"        reg_enum: {rust_str('Reg')},")
        lines.append("        methods: &[")
        for row in rows:
            if row["arch"] != arch:
                continue
            lines.append(
                f"            AsmMethodInfo {{ name: {rust_str(row['mnemonic'])}, "
                f"kinds: {kinds_rust(row['kinds'])} }},"
            )
        lines.append("        ],")
        lines.append("    },")
    lines.extend(["];", ""])
    return "\n".join(lines)


def main():
    rows = parse_rows()
    root = pathlib.Path(__file__).resolve().parent.parent
    lir_path = root / "compiler" / "lir" / "src" / "asm_table.rs"
    frontend_path = root / "compiler" / "frontend" / "src" / "asm_names.rs"
    lir_path.write_text(emit_lir(rows), encoding="ascii")
    frontend_path.write_text(emit_frontend(rows), encoding="ascii")
    x86 = sum(1 for r in rows if r["arch"] == "x86_64")
    a64 = sum(1 for r in rows if r["arch"] == "aarch64")
    print(f"x86_64: {x86} instructions")
    print(f"aarch64: {a64} instructions")
    print(f"wrote {lir_path}")
    print(f"wrote {frontend_path}")


if __name__ == "__main__":
    main()

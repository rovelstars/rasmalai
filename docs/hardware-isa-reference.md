# ISA reference pointers for `@std/hardware/asm`

Short orientation notes for the instructions the freestanding runtime and
`@std/hardware/asm` intrinsics use. These summaries are written for this
repository. The official manuals are authoritative; check them before
relying on any encoding or privilege rule below.

## Official sources

- Intel Software Developer Manuals landing page (combined volumes and
  per-volume PDFs):
  https://www.intel.com/content/www/us/en/developer/articles/technical/intel-sdm.html
- Intel SDM Volume 2A-2D, Instruction Set Reference A-Z (order 325383),
  combined PDF:
  https://cdrdv2-public.intel.com/835757/325383-sdm-vol-2abcd.pdf
- Intel SDM Volume 3 (system programming: IDT, APIC, privilege rules) is
  in the same combined set on the landing page.
- Arm Architecture Reference Manual for A-profile (DDI0487), HTML:
  https://support.arm.com/documentation/ddi0487/md
  (DAIF is chapter C5.2.3; barriers and hints are C5.1.3; the exception
  model and VBAR_EL1 are in Part D.)
- Arm A64 instruction descriptions (DDI0602), indexed by encoding:
  https://support.arm.com/documentation/ddi0602/2026-09/Index-by-Encoding/Branches--Exception-Generating-and-System-instructions
- The 8259 PIC programming sequence is not in the Intel SDM. It comes
  from the Intel 8259A datasheet and PC/AT conventions (ICW1-ICW4,
  master at ports 0x20/0x21, slave at 0xA0/0xA1, remap base 32 so IRQ0
  becomes vector 32, EOI is value 0x20 written to the command port).
- GIC register maps are in the Arm GIC manuals (IHI 0048 for GICv2,
  IHI 0069 for GICv3). On QEMU `virt`, the distributor and redistributor
  are found from the machine description; a freestanding image reads
  fixed base addresses for that machine.

## x86-64 instructions used

All of these need ring 0 (CPL 0) in 64-bit mode unless noted. Our kernel
runs at CPL 0.

| Instruction | Opcode | Effect |
|---|---|---|
| `CLI` | `FA` | Clear IF in EFLAGS. Maskable interrupts stop being taken. Exceptions and NMI are not affected. |
| `STI` | `FB` | Set IF. Takes effect after the following instruction, so `STI` followed by `RET` still returns before the interrupt is taken. |
| `HLT` | `F4` | Halt until a wakeup event (interrupt). Used by idle loops. |
| `IN AL, DX` | `EC` | Read byte from port in `DX` into `AL`. |
| `IN AL, imm8` | `E4` | Read byte from immediate port (0-255 only). |
| `OUT DX, AL` | `EE` | Write byte in `AL` to port in `DX`. |
| `OUT imm8, AL` | `E6` | Write byte to immediate port (0-255 only). |
| `LIDT [mem]` | `0F 01 /2` | Load IDTR from the 10-byte pseudo-descriptor (limit u16 + base u64). |
| `IRETQ` | `48 CF` | Return from interrupt or exception, restoring RIP, CS, RFLAGS, and (privilege change) RSP/SS. |
| `PUSHF` / `POPF` | `9C` / `9D` | Push/pop RFLAGS. The standard way to save and restore IF around a critical section. |
| `CPUID` | `0F A2` | Feature query: set EAX to a leaf, read back EAX-EDX. Clobbers EBX. |
| `RDMSR` / `WRMSR` | `0F 32` / `0F 30` | Read/write model-specific register index in ECX, value in EDX:EAX. |

Interrupt gate descriptor (16 bytes): handler offset[31:0], segment
selector, byte with IST+type (0x8E = present, ring 0, 64-bit interrupt
gate), handler offset[63:32], reserved zero. The PVH boot GDT in
`freestanding_stub.rs` puts the ring-0 64-bit code segment at selector
`0x08`, which is the selector these gates use.

## AArch64 instructions used

Exception level 1 (EL1) is where a freestanding kernel runs.

| Instruction | Encoding sketch | Effect |
|---|---|---|
| `MRS Xt, <sysreg>` | system-move, L=1 | Read system register into `Xt`. |
| `MSR <sysreg>, Xt` | system-move, L=0 | Write `Xt` to system register. |
| `MSR DAIFSet, #imm4` | op0=00, op1=011, CRn=0100, op2=110 | Set PSTATE mask bits. imm4 bit 1 is the IRQ mask (I). `#2` masks IRQs. |
| `MSR DAIFClr, #imm4` | op0=00, op1=011, CRn=0100, op2=111 | Clear PSTATE mask bits. `#2` unmasks IRQs. |
| `MRS Xt, DAIF` | op0=11, op1=011, CRn=0100, CRm=0010, op2=001 | Read mask bits: D is bit 9, A bit 8, I bit 7, F bit 6 of the value. |
| `MSR VBAR_EL1, Xt` | system-move | Set exception vector table base (must be 2048-byte aligned). |
| `WFI` | hint, CRn=0010, op2=011 | Sleep until a wakeup event. Equivalent role to x86 `HLT`. |
| `DSB <option>` | CRn=0011, op2=100 | Data synchronization barrier. `DSB SY` waits for all prior memory accesses to complete system-wide. |
| `DMB <option>` | CRn=0011, op2=101 | Data memory barrier (ordering without completion). |
| `ISB` | CRn=0011, op2=110 | Instruction synchronization barrier; flushes pipelines after system register or page table changes. |
| `ERET` | `D69F03E0` | Return from exception to the saved EL/PC/SP in SPSR_EL1/ELR_EL1. |

Why barriers matter here: AArch64 memory ordering is weaker than
x86-64. Volatile/MMIO accesses through `Pointer` are not enough on
their own when a device register write must be ordered against other
accesses. MMIO sequences typically end with `DSB SY`, and system
register writes that take effect for following instructions (VBAR_EL1
is the classic case) need `ISB`. The asm intrinsics expose named
barriers so driver code states the ordering it needs instead of
relying on x86 intuition.

// Hardware interrupt floor. Hosted builds get stubs from sync.rs; this
// module provides the real tables only under the freestanding feature.
#![allow(dead_code)]

include!("isr_stubs.rs");

// host_exports.txt lists both symbols unconditionally, and the Windows
// .def linker rejects exports of undefined symbols, so hosted builds
// need stubs even though the real floor is freestanding-only.
#[cfg(not(feature = "freestanding"))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_irq_dispatch(_vec: u64, _err: u64) -> usize {
    0
}

#[cfg(not(feature = "freestanding"))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_a64_exception(_kind: u64) {}

#[cfg(feature = "freestanding")]
use core::sync::atomic::{AtomicUsize, Ordering};

#[cfg(feature = "freestanding")]
struct FidSlot {
    fid_lo: AtomicUsize,
    fid_hi: AtomicUsize,
    addr: AtomicUsize,
}

#[cfg(feature = "freestanding")]
static FID_MAP: [FidSlot; 24] = [const {
    FidSlot {
        fid_lo: AtomicUsize::new(0),
        fid_hi: AtomicUsize::new(0),
        addr: AtomicUsize::new(0),
    }
}; 24];

#[cfg(feature = "freestanding")]
fn fid_store(fid: u64, addr: usize) {
    let lo = fid as usize;
    let hi = (fid >> 32) as usize;
    for slot in &FID_MAP {
        if slot.addr.load(Ordering::SeqCst) != 0
            && slot.fid_lo.load(Ordering::SeqCst) == lo
            && slot.fid_hi.load(Ordering::SeqCst) == hi
        {
            slot.addr.store(addr, Ordering::SeqCst);
            return;
        }
    }
    for slot in &FID_MAP {
        if slot.addr.load(Ordering::SeqCst) == 0 {
            slot.fid_lo.store(lo, Ordering::SeqCst);
            slot.fid_hi.store(hi, Ordering::SeqCst);
            slot.addr.store(addr, Ordering::SeqCst);
            return;
        }
    }
}

#[cfg(feature = "freestanding")]
fn fid_lookup(fid: u64) -> usize {
    let lo = fid as usize;
    let hi = (fid >> 32) as usize;
    for slot in &FID_MAP {
        let addr = slot.addr.load(Ordering::SeqCst);
        if addr != 0
            && slot.fid_lo.load(Ordering::SeqCst) == lo
            && slot.fid_hi.load(Ordering::SeqCst) == hi
        {
            return addr;
        }
    }
    0
}

#[cfg(all(feature = "freestanding", not(any(
    all(target_arch = "x86_64", target_os = "none"),
    all(target_arch = "aarch64", target_os = "none")
))))]
pub(crate) fn install() {}

#[cfg(all(
    feature = "freestanding",
    not(all(target_arch = "x86_64", target_os = "none")),
    not(all(target_arch = "aarch64", target_os = "none"))
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_hw_register(_vector: i64, _fid: i64) -> i64 {
    0
}

#[cfg(all(
    feature = "freestanding",
    not(all(target_arch = "x86_64", target_os = "none")),
    not(all(target_arch = "aarch64", target_os = "none"))
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_hw_register_code(fid: i64, addr: i64) {
    fid_store(fid as u64, addr as usize);
}

#[cfg(all(
    feature = "freestanding",
    not(all(target_arch = "x86_64", target_os = "none")),
    not(all(target_arch = "aarch64", target_os = "none"))
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_hw_enable() {}

#[cfg(all(
    feature = "freestanding",
    not(all(target_arch = "x86_64", target_os = "none")),
    not(all(target_arch = "aarch64", target_os = "none"))
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_hw_disable() {}

#[cfg(all(
    feature = "freestanding",
    not(all(target_arch = "x86_64", target_os = "none")),
    not(all(target_arch = "aarch64", target_os = "none"))
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_hw_enabled() -> i64 {
    0
}

#[cfg(all(
    feature = "freestanding",
    not(all(target_arch = "x86_64", target_os = "none")),
    not(all(target_arch = "aarch64", target_os = "none"))
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_hw_end(_vector: i64) {}

#[cfg(all(
    feature = "freestanding",
    not(all(target_arch = "x86_64", target_os = "none")),
    not(all(target_arch = "aarch64", target_os = "none"))
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_port_in(_port: i64) -> i64 {
    0
}

#[cfg(all(
    feature = "freestanding",
    not(all(target_arch = "x86_64", target_os = "none")),
    not(all(target_arch = "aarch64", target_os = "none"))
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_port_out(_port: i64, _value: i64) {}

#[cfg(all(
    feature = "freestanding",
    not(all(target_arch = "x86_64", target_os = "none")),
    not(all(target_arch = "aarch64", target_os = "none"))
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_asm_wait() {}

#[cfg(all(
    feature = "freestanding",
    not(all(target_arch = "x86_64", target_os = "none")),
    not(all(target_arch = "aarch64", target_os = "none"))
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_asm_pause() {}

#[cfg(all(
    feature = "freestanding",
    not(all(target_arch = "x86_64", target_os = "none")),
    not(all(target_arch = "aarch64", target_os = "none"))
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_asm_barrier() {}

#[cfg(all(
    feature = "freestanding",
    not(all(target_arch = "x86_64", target_os = "none")),
    not(all(target_arch = "aarch64", target_os = "none"))
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sysreg_read(_reg: i64) -> i64 {
    0
}

#[cfg(all(
    feature = "freestanding",
    not(all(target_arch = "x86_64", target_os = "none")),
    not(all(target_arch = "aarch64", target_os = "none"))
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sysreg_write(_reg: i64, _value: i64) {}

#[cfg(all(
    feature = "freestanding",
    not(all(target_arch = "x86_64", target_os = "none")),
    not(all(target_arch = "aarch64", target_os = "none"))
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_msr_read(_index: i64) -> i64 {
    0
}

#[cfg(all(
    feature = "freestanding",
    not(all(target_arch = "x86_64", target_os = "none")),
    not(all(target_arch = "aarch64", target_os = "none"))
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_msr_write(_index: i64, _value: i64) {}

#[cfg(all(
    feature = "freestanding",
    not(all(target_arch = "x86_64", target_os = "none")),
    not(all(target_arch = "aarch64", target_os = "none"))
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_cpuid(_leaf: i64, _subleaf: i64, _which: i64) -> i64 {
    0
}

#[cfg(all(
    feature = "freestanding",
    not(all(target_arch = "x86_64", target_os = "none")),
    not(all(target_arch = "aarch64", target_os = "none"))
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_rdtsc() -> i64 {
    0
}

#[cfg(all(
    feature = "freestanding",
    not(all(target_arch = "x86_64", target_os = "none")),
    not(all(target_arch = "aarch64", target_os = "none"))
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_cr3_read() -> i64 {
    0
}

#[cfg(all(
    feature = "freestanding",
    not(all(target_arch = "x86_64", target_os = "none")),
    not(all(target_arch = "aarch64", target_os = "none"))
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_cr3_write(_value: i64) {}

#[cfg(all(
    feature = "freestanding",
    not(all(target_arch = "x86_64", target_os = "none")),
    not(all(target_arch = "aarch64", target_os = "none"))
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_invlpg(_addr: i64) {}

#[cfg(all(
    feature = "freestanding",
    not(all(target_arch = "x86_64", target_os = "none")),
    not(all(target_arch = "aarch64", target_os = "none"))
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_dc_cvac(_addr: i64) {}

#[cfg(all(
    feature = "freestanding",
    not(all(target_arch = "x86_64", target_os = "none")),
    not(all(target_arch = "aarch64", target_os = "none"))
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_ic_ivau(_addr: i64) {}

#[cfg(all(
    feature = "freestanding",
    not(all(target_arch = "x86_64", target_os = "none")),
    not(all(target_arch = "aarch64", target_os = "none"))
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_asm_dsb() {}

#[cfg(all(
    feature = "freestanding",
    not(all(target_arch = "x86_64", target_os = "none")),
    not(all(target_arch = "aarch64", target_os = "none"))
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_asm_dmb() {}

#[cfg(all(
    feature = "freestanding",
    not(all(target_arch = "x86_64", target_os = "none")),
    not(all(target_arch = "aarch64", target_os = "none"))
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_asm_isb() {}

#[cfg(all(feature = "freestanding", target_arch = "x86_64", target_os = "none"))]
mod x86_impl {
    use super::{fid_lookup, fid_store};
    use core::sync::atomic::{AtomicUsize, Ordering};

    pub(crate) use crate::freestanding_stub::bump::{outb, serial_puts};

    static HANDLERS: [AtomicUsize; 256] = [const { AtomicUsize::new(0) }; 256];

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct IdtEntry {
        offset_lo: u16,
        selector: u16,
        ist: u8,
        attrs: u8,
        offset_mid: u16,
        offset_hi: u32,
        reserved: u32,
    }

    static mut IDT: [IdtEntry; 256] = [const {
        IdtEntry {
            offset_lo: 0,
            selector: 0,
            ist: 0,
            attrs: 0,
            offset_mid: 0,
            offset_hi: 0,
            reserved: 0,
        }
    }; 256];

    #[repr(C, packed)]
    struct IdtPtr {
        limit: u16,
        base: u64,
    }

    #[inline(always)]
    fn inb(port: u16) -> u8 {
        let value: u8;
        unsafe {
            core::arch::asm!("in al, dx", in("dx") port, out("al") value, options(nostack, preserves_flags));
        }
        value
    }

    fn io_wait() {
        outb(0x80, 0);
    }

    pub(crate) fn install() {
        unsafe {
            let idt = &mut *core::ptr::addr_of_mut!(IDT);
            for (i, entry) in idt.iter_mut().enumerate() {
                let addr = super::isr_stub_addr(i);
                *entry = IdtEntry {
                    offset_lo: addr as u16,
                    selector: 0x08,
                    ist: 0,
                    attrs: 0x8e,
                    offset_mid: (addr >> 16) as u16,
                    offset_hi: (addr >> 32) as u32,
                    reserved: 0,
                };
            }
            let ptr = IdtPtr {
                limit: (256 * 16 - 1) as u16,
                base: core::ptr::addr_of_mut!(IDT) as u64,
            };
            cli();
            core::arch::asm!("lidt [{}]", in(reg) &ptr, options(nostack));
            outb(0x20, 0x11);
            io_wait();
            outb(0xa0, 0x11);
            io_wait();
            outb(0x21, 32);
            io_wait();
            outb(0xa1, 40);
            io_wait();
            outb(0x21, 4);
            io_wait();
            outb(0xa1, 2);
            io_wait();
            outb(0x21, 1);
            io_wait();
            outb(0xa1, 1);
            io_wait();
            outb(0x21, 0xff);
            outb(0xa1, 0xff);
        }
    }

    #[inline(always)]
    fn cli() {
        unsafe {
            core::arch::asm!("cli", options(nostack, preserves_flags));
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_irq_dispatch(vec: u64, err: u64) -> usize {
        let v = vec as usize;
        if v >= 256 {
            return 0;
        }
        let handler = HANDLERS[v].load(Ordering::SeqCst);
        if handler != 0 {
            return handler;
        }
        if vec < 32 {
            exception_report(vec, err);
            loop {
                unsafe {
                    core::arch::asm!("cli", options(nostack, preserves_flags));
                    core::arch::asm!("hlt", options(nostack, preserves_flags));
                }
            }
        }
        0
    }

    fn exception_report(vec: u64, err: u64) {
        let mut buf = [0u8; 64];
        let mut len = 0usize;
        let head = b"rnx-fs: exception ";
        buf[len..len + head.len()].copy_from_slice(head);
        len += head.len();
        let mut tmp = [0u8; 20];
        let mut tlen = 0usize;
        let mut n = vec;
        if n == 0 {
            tmp[tlen] = b'0';
            tlen += 1;
        } else {
            let mut rev = [0u8; 20];
            let mut rlen = 0usize;
            while n > 0 {
                rev[rlen] = b'0' + (n % 10) as u8;
                rlen += 1;
                n /= 10;
            }
            while rlen > 0 {
                rlen -= 1;
                tmp[tlen] = rev[rlen];
                tlen += 1;
            }
        }
        buf[len..len + tlen].copy_from_slice(&tmp[..tlen]);
        len += tlen;
        let mid = b" err=0x";
        buf[len..len + mid.len()].copy_from_slice(mid);
        len += mid.len();
        let mut started = false;
        for shift in (0..16).rev() {
            let digit = ((err >> (shift * 4)) & 0xf) as u8;
            if digit != 0 || started || shift == 0 {
                started = true;
                buf[len] = if digit < 10 { b'0' + digit } else { b'a' + digit - 10 };
                len += 1;
            }
        }
        buf[len] = b'\n';
        len += 1;
        serial_puts(&buf[..len]);
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_hw_register(vector: i64, fid: i64) -> i64 {
        if !(0..256).contains(&vector) {
            return 0;
        }
        let addr = fid_lookup(fid as u64);
        if addr == 0 {
            return 0;
        }
        HANDLERS[vector as usize].store(addr, Ordering::SeqCst);
        if (32..48).contains(&vector) {
            let line = (vector - 32) as u16;
            let port = if line < 8 { 0x21 } else { 0xa1 };
            let mask = inb(port);
            outb(port, mask & !(1u8 << (line & 7)));
        }
        1
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_hw_register_code(fid: i64, addr: i64) {
        fid_store(fid as u64, addr as usize);
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_hw_enable() {
        unsafe {
            core::arch::asm!("sti", options(nostack, preserves_flags));
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_hw_disable() {
        unsafe {
            core::arch::asm!("cli", options(nostack, preserves_flags));
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_hw_enabled() -> i64 {
        let flags: u64;
        unsafe {
            core::arch::asm!("pushfq; pop {}", out(reg) flags, options(nostack));
        }
        ((flags >> 9) & 1) as i64
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_hw_end(vector: i64) {
        if (32..48).contains(&vector) {
            outb(0x20, 0x20);
            if vector - 32 >= 8 {
                outb(0xa0, 0x20);
            }
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_port_in(port: i64) -> i64 {
        let value: u8;
        unsafe {
            core::arch::asm!("in al, dx", in("dx") port as u16, out("al") value, options(nostack, preserves_flags));
        }
        value as i64
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_port_out(port: i64, value: i64) {
        outb(port as u16, value as u8);
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_asm_wait() {
        unsafe {
            core::arch::asm!("hlt", options(nostack, preserves_flags));
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_asm_pause() {
        unsafe {
            core::arch::asm!("pause", options(nostack, preserves_flags));
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_asm_barrier() {
        unsafe {
            core::arch::asm!("mfence", options(nostack, preserves_flags));
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_sysreg_read(_reg: i64) -> i64 {
        0
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_sysreg_write(_reg: i64, _value: i64) {}

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_msr_read(index: i64) -> i64 {
        let lo: u32;
        let hi: u32;
        unsafe {
            core::arch::asm!("rdmsr", in("ecx") index as u32, out("eax") lo, out("edx") hi, options(nostack, preserves_flags));
        }
        (((hi as u64) << 32) | lo as u64) as i64
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_msr_write(index: i64, value: i64) {
        unsafe {
            core::arch::asm!("wrmsr", in("ecx") index as u32, in("eax") value as u32, in("edx") (value >> 32) as u32, options(nostack, preserves_flags));
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_cpuid(leaf: i64, subleaf: i64, which: i64) -> i64 {
        let result = core::arch::x86_64::__cpuid_count(leaf as u32, subleaf as u32);
        match which {
            0 => result.eax as i64,
            1 => result.ebx as i64,
            2 => result.ecx as i64,
            3 => result.edx as i64,
            _ => 0,
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_rdtsc() -> i64 {
        let lo: u32;
        let hi: u32;
        unsafe {
            core::arch::asm!("rdtsc", out("eax") lo, out("edx") hi, options(nostack, preserves_flags));
        }
        (((hi as u64) << 32) | lo as u64) as i64
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_cr3_read() -> i64 {
        let value: u64;
        unsafe {
            core::arch::asm!("mov {}, cr3", out(reg) value, options(nostack, preserves_flags));
        }
        value as i64
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_cr3_write(value: i64) {
        unsafe {
            core::arch::asm!("mov cr3, {}", in(reg) value as u64, options(nostack, preserves_flags));
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_invlpg(addr: i64) {
        unsafe {
            core::arch::asm!("invlpg [{}]", in(reg) addr as u64, options(nostack, preserves_flags));
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_dc_cvac(_addr: i64) {}

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_ic_ivau(_addr: i64) {}

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_asm_dsb() {
        unsafe {
            core::arch::asm!("mfence", options(nostack, preserves_flags));
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_asm_dmb() {
        unsafe {
            core::arch::asm!("mfence", options(nostack, preserves_flags));
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_asm_isb() {
        unsafe {
            core::arch::asm!("lfence", options(nostack, preserves_flags));
        }
    }
}

#[cfg(all(feature = "freestanding", target_arch = "x86_64", target_os = "none"))]
core::arch::global_asm!(
    r#"
    .section .text.isr, "ax", @progbits
    .balign 16
    .global rnx_isr_common
rnx_isr_common:
    cmp qword ptr [rsp], 8
    je rnx_isr_has_err
    cmp qword ptr [rsp], 10
    je rnx_isr_has_err
    cmp qword ptr [rsp], 11
    je rnx_isr_has_err
    cmp qword ptr [rsp], 12
    je rnx_isr_has_err
    cmp qword ptr [rsp], 13
    je rnx_isr_has_err
    cmp qword ptr [rsp], 14
    je rnx_isr_has_err
    cmp qword ptr [rsp], 17
    je rnx_isr_has_err
    cmp qword ptr [rsp], 21
    je rnx_isr_has_err
    cmp qword ptr [rsp], 29
    je rnx_isr_has_err
    cmp qword ptr [rsp], 30
    je rnx_isr_has_err
    push rax
    push rax
    mov rax, qword ptr [rsp + 16]
    mov qword ptr [rsp + 8], rax
    mov qword ptr [rsp + 16], 0
    pop rax
rnx_isr_has_err:
    push rax
    push rbx
    push rcx
    push rdx
    push rsi
    push rdi
    push rbp
    push r8
    push r9
    push r10
    push r11
    push r12
    push r13
    push r14
    push r15
    sub rsp, 256
    movups xmmword ptr [rsp], xmm0
    movups xmmword ptr [rsp + 16], xmm1
    movups xmmword ptr [rsp + 32], xmm2
    movups xmmword ptr [rsp + 48], xmm3
    movups xmmword ptr [rsp + 64], xmm4
    movups xmmword ptr [rsp + 80], xmm5
    movups xmmword ptr [rsp + 96], xmm6
    movups xmmword ptr [rsp + 112], xmm7
    movups xmmword ptr [rsp + 128], xmm8
    movups xmmword ptr [rsp + 144], xmm9
    movups xmmword ptr [rsp + 160], xmm10
    movups xmmword ptr [rsp + 176], xmm11
    movups xmmword ptr [rsp + 192], xmm12
    movups xmmword ptr [rsp + 208], xmm13
    movups xmmword ptr [rsp + 224], xmm14
    movups xmmword ptr [rsp + 240], xmm15
    mov rbp, rsp
    and rsp, -16
    mov rdi, qword ptr [rbp + 376]
    mov rsi, qword ptr [rbp + 384]
    call rnx_irq_dispatch
    test rax, rax
    jz rnx_isr_done
    mov rdi, qword ptr [rbp + 376]
    mov rsi, qword ptr [rbp + 384]
    call rax
rnx_isr_done:
    mov rsp, rbp
    movups xmm0, xmmword ptr [rsp]
    movups xmm1, xmmword ptr [rsp + 16]
    movups xmm2, xmmword ptr [rsp + 32]
    movups xmm3, xmmword ptr [rsp + 48]
    movups xmm4, xmmword ptr [rsp + 64]
    movups xmm5, xmmword ptr [rsp + 80]
    movups xmm6, xmmword ptr [rsp + 96]
    movups xmm7, xmmword ptr [rsp + 112]
    movups xmm8, xmmword ptr [rsp + 128]
    movups xmm9, xmmword ptr [rsp + 144]
    movups xmm10, xmmword ptr [rsp + 160]
    movups xmm11, xmmword ptr [rsp + 176]
    movups xmm12, xmmword ptr [rsp + 192]
    movups xmm13, xmmword ptr [rsp + 208]
    movups xmm14, xmmword ptr [rsp + 224]
    movups xmm15, xmmword ptr [rsp + 240]
    add rsp, 256
    pop r15
    pop r14
    pop r13
    pop r12
    pop r11
    pop r10
    pop r9
    pop r8
    pop rbp
    pop rdi
    pop rsi
    pop rdx
    pop rcx
    pop rbx
    pop rax
    add rsp, 16
    iretq
    "#
);

#[cfg(all(feature = "freestanding", target_arch = "x86_64", target_os = "none"))]
pub(crate) fn install() {
    x86_impl::install();
}

#[cfg(all(feature = "freestanding", target_arch = "aarch64", target_os = "none"))]
mod a64_impl {
    use super::{fid_lookup, fid_store};
    use core::sync::atomic::{AtomicUsize, Ordering};

    static HANDLERS: [AtomicUsize; 1024] = [const { AtomicUsize::new(0) }; 1024];

    unsafe extern "C" {
        static rnx_a64_vectors: u8;
    }

    pub(crate) fn install() {
        let base = unsafe { &raw const rnx_a64_vectors as u64 };
        unsafe {
            core::arch::asm!("msr VBAR_EL1, {}", in(reg) base, options(nostack, preserves_flags));
            core::arch::asm!("dsb sy", options(nostack, preserves_flags));
            core::arch::asm!("isb", options(nostack, preserves_flags));
            // GICv3 on QEMU virt: distributor at 0x0800_0000,
            // primary redistributor at 0x080a_0000.
            core::arch::asm!("msr ICC_SRE_EL1, {}", in(reg) 0xfu64, options(nostack, preserves_flags));
            core::arch::asm!("msr ICC_CTLR_EL1, {}", in(reg) 0u64, options(nostack, preserves_flags));
            core::arch::asm!("msr ICC_PMR_EL1, {}", in(reg) 0xffu64, options(nostack, preserves_flags));
            core::arch::asm!("isb", options(nostack, preserves_flags));
            core::ptr::write_volatile(0x0800_0000usize as *mut u32, 1 << 4);
            core::ptr::write_volatile(0x080a_0014usize as *mut u32, 0);
            let mut spins = 0u32;
            while core::ptr::read_volatile(0x080a_0014usize as *const u32) & (1 << 4) != 0
                && spins < 100_000_000
            {
                spins += 1;
            }
            core::ptr::write_volatile(
                0x080b_0080usize as *mut u32,
                core::ptr::read_volatile(0x080b_0080usize as *const u32) | (1 << 14),
            );
            core::ptr::write_volatile(0x0800_0000usize as *mut u32, 0x17);
            for _ in 0..1_000_000u32 {
                core::ptr::write_volatile(0x080b_0100usize as *mut u32, 1 << 14);
                core::arch::asm!("dsb sy", options(nostack, preserves_flags));
                if core::ptr::read_volatile(0x080b_0100usize as *const u32) & (1 << 14) != 0 {
                    break;
                }
            }
            core::arch::asm!("dsb sy", options(nostack, preserves_flags));
            core::arch::asm!("isb", options(nostack, preserves_flags));
        }
    }

    fn serial_puts(bytes: &[u8]) {
        unsafe {
            core::ptr::write_volatile(0x0900_0024usize as *mut u8, 1);
            core::ptr::write_volatile(0x0900_0025usize as *mut u8, 3);
        }
        for &b in bytes {
            unsafe {
                core::ptr::write_volatile(0x0900_0000usize as *mut u8, b);
            }
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn rnx_a64_exception(kind: u64) {
        match kind {
            1 | 5 | 9 | 13 => {
                let intid: u64;
                unsafe {
                    core::arch::asm!("mrs {}, ICC_IAR1_EL1", out(reg) intid, options(nostack, preserves_flags));
                }
                if (intid as usize) < 1024 {
                    let handler = HANDLERS[intid as usize].load(Ordering::SeqCst);
                    if handler != 0 {
                        let f: unsafe extern "C" fn(u64) = unsafe { core::mem::transmute(handler) };
                        unsafe { f(intid) };
                    }
                }
                unsafe {
                    core::arch::asm!("msr ICC_EOIR1_EL1, {}", in(reg) intid, options(nostack, preserves_flags));
                    core::arch::asm!("dsb sy", options(nostack, preserves_flags));
                    core::arch::asm!("isb", options(nostack, preserves_flags));
                }
            }
            _ => {
                let mut buf = *b"rnx-a64: exception kind=00\n";
                buf[24] = b'0' + (kind / 10) as u8;
                buf[25] = b'0' + (kind % 10) as u8;
                serial_puts(&buf);
                loop {
                    unsafe {
                        core::arch::asm!("wfi", options(nostack, preserves_flags));
                    }
                }
            }
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_hw_register(vector: i64, fid: i64) -> i64 {
        if !(0..1024).contains(&vector) {
            return 0;
        }
        let addr = fid_lookup(fid as u64);
        if addr == 0 {
            return 0;
        }
        HANDLERS[vector as usize].store(addr, Ordering::SeqCst);
        1
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_hw_register_code(fid: i64, addr: i64) {
        fid_store(fid as u64, addr as usize);
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_hw_enable() {
        unsafe {
            core::arch::asm!("msr DAIFClr, #2", options(nostack, preserves_flags));
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_hw_disable() {
        unsafe {
            core::arch::asm!("msr DAIFSet, #2", options(nostack, preserves_flags));
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_hw_enabled() -> i64 {
        let daif: u64;
        unsafe {
            core::arch::asm!("mrs {}, DAIF", out(reg) daif, options(nostack, preserves_flags));
        }
        (((daif >> 7) & 1) ^ 1) as i64
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_hw_end(vector: i64) {
        unsafe {
            core::arch::asm!("msr ICC_EOIR1_EL1, {}", in(reg) vector as u64, options(nostack, preserves_flags));
            core::arch::asm!("dsb sy", options(nostack, preserves_flags));
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_port_in(_port: i64) -> i64 {
        0
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_port_out(_port: i64, _value: i64) {}

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_asm_wait() {
        unsafe {
            core::arch::asm!("wfi", options(nostack, preserves_flags));
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_asm_pause() {
        unsafe {
            core::arch::asm!("yield", options(nostack, preserves_flags));
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_asm_barrier() {
        unsafe {
            core::arch::asm!("dsb sy", options(nostack, preserves_flags));
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_sysreg_read(reg: i64) -> i64 {
        let value: u64 = match reg {
            0 => {
                let v: u64;
                unsafe { core::arch::asm!("mrs {}, VBAR_EL1", out(reg) v, options(nostack, preserves_flags)) };
                v
            }
            1 => {
                let v: u64;
                unsafe { core::arch::asm!("mrs {}, DAIF", out(reg) v, options(nostack, preserves_flags)) };
                v
            }
            2 => {
                let v: u64;
                unsafe { core::arch::asm!("mrs {}, SPSR_EL1", out(reg) v, options(nostack, preserves_flags)) };
                v
            }
            3 => {
                let v: u64;
                unsafe { core::arch::asm!("mrs {}, ELR_EL1", out(reg) v, options(nostack, preserves_flags)) };
                v
            }
            4 => {
                let v: u64;
                unsafe { core::arch::asm!("mrs {}, ESR_EL1", out(reg) v, options(nostack, preserves_flags)) };
                v
            }
            5 => {
                let v: u64;
                unsafe { core::arch::asm!("mrs {}, FAR_EL1", out(reg) v, options(nostack, preserves_flags)) };
                v
            }
            6 => {
                let v: u64;
                unsafe { core::arch::asm!("mrs {}, ICC_IAR1_EL1", out(reg) v, options(nostack, preserves_flags)) };
                v
            }
            7 => {
                let v: u64;
                unsafe { core::arch::asm!("mrs {}, S3_0_C12_C12_1", out(reg) v, options(nostack, preserves_flags)) };
                v
            }
            8 => {
                let v: u64;
                unsafe { core::arch::asm!("mrs {}, TPIDR_EL1", out(reg) v, options(nostack, preserves_flags)) };
                v
            }
            9 => {
                let v: u64;
                unsafe { core::arch::asm!("mrs {}, CONTEXTIDR_EL1", out(reg) v, options(nostack, preserves_flags)) };
                v
            }
            10 => {
                let v: u64;
                unsafe { core::arch::asm!("mrs {}, CNTP_CTL_EL0", out(reg) v, options(nostack, preserves_flags)) };
                v
            }
            11 => {
                let v: u64;
                unsafe { core::arch::asm!("mrs {}, CNTP_TVAL_EL0", out(reg) v, options(nostack, preserves_flags)) };
                v
            }
            12 => {
                let v: u64;
                unsafe { core::arch::asm!("mrs {}, CNTP_CVAL_EL0", out(reg) v, options(nostack, preserves_flags)) };
                v
            }
            13 => {
                let v: u64;
                unsafe { core::arch::asm!("mrs {}, CNTFRQ_EL0", out(reg) v, options(nostack, preserves_flags)) };
                v
            }
            14 => {
                let v: u64;
                unsafe { core::arch::asm!("mrs {}, CNTVCT_EL0", out(reg) v, options(nostack, preserves_flags)) };
                v
            }
            15 => {
                let v: u64;
                unsafe { core::arch::asm!("mrs {}, TTBR0_EL1", out(reg) v, options(nostack, preserves_flags)) };
                v
            }
            16 => {
                let v: u64;
                unsafe { core::arch::asm!("mrs {}, TTBR1_EL1", out(reg) v, options(nostack, preserves_flags)) };
                v
            }
            17 => {
                let v: u64;
                unsafe { core::arch::asm!("mrs {}, SCTLR_EL1", out(reg) v, options(nostack, preserves_flags)) };
                v
            }
            _ => 0,
        };
        value as i64
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_sysreg_write(reg: i64, value: i64) {
        let v = value as u64;
        unsafe {
            match reg {
                0 => core::arch::asm!("msr VBAR_EL1, {}", in(reg) v, options(nostack, preserves_flags)),
                1 => core::arch::asm!("msr DAIF, {}", in(reg) v, options(nostack, preserves_flags)),
                2 => core::arch::asm!("msr SPSR_EL1, {}", in(reg) v, options(nostack, preserves_flags)),
                3 => core::arch::asm!("msr ELR_EL1, {}", in(reg) v, options(nostack, preserves_flags)),
                4 => core::arch::asm!("msr ESR_EL1, {}", in(reg) v, options(nostack, preserves_flags)),
                5 => core::arch::asm!("msr FAR_EL1, {}", in(reg) v, options(nostack, preserves_flags)),
                6 => core::arch::asm!("msr S3_0_C12_C12_0, {}", in(reg) v, options(nostack, preserves_flags)),
                7 => core::arch::asm!("msr ICC_EOIR1_EL1, {}", in(reg) v, options(nostack, preserves_flags)),
                8 => core::arch::asm!("msr TPIDR_EL1, {}", in(reg) v, options(nostack, preserves_flags)),
                9 => core::arch::asm!("msr CONTEXTIDR_EL1, {}", in(reg) v, options(nostack, preserves_flags)),
                10 => core::arch::asm!("msr CNTP_CTL_EL0, {}", in(reg) v, options(nostack, preserves_flags)),
                11 => core::arch::asm!("msr CNTP_TVAL_EL0, {}", in(reg) v, options(nostack, preserves_flags)),
                12 => core::arch::asm!("msr CNTP_CVAL_EL0, {}", in(reg) v, options(nostack, preserves_flags)),
                13 | 14 => {}
                15 => core::arch::asm!("msr TTBR0_EL1, {}", in(reg) v, options(nostack, preserves_flags)),
                16 => core::arch::asm!("msr TTBR1_EL1, {}", in(reg) v, options(nostack, preserves_flags)),
                17 => core::arch::asm!("msr SCTLR_EL1, {}", in(reg) v, options(nostack, preserves_flags)),
                _ => {}
            }
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_msr_read(_index: i64) -> i64 {
        0
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_msr_write(_index: i64, _value: i64) {}

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_cpuid(_leaf: i64, _subleaf: i64, _which: i64) -> i64 {
        0
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_rdtsc() -> i64 {
        let value: u64;
        unsafe {
            core::arch::asm!("mrs {}, CNTVCT_EL0", out(reg) value, options(nostack, preserves_flags));
        }
        value as i64
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_cr3_read() -> i64 {
        0
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_cr3_write(_value: i64) {}

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_invlpg(_addr: i64) {}

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_dc_cvac(addr: i64) {
        unsafe {
            core::arch::asm!("dc cvac, {}", in(reg) addr as u64, options(nostack, preserves_flags));
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_ic_ivau(addr: i64) {
        unsafe {
            core::arch::asm!("ic ivau, {}", in(reg) addr as u64, options(nostack, preserves_flags));
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_asm_dsb() {
        unsafe {
            core::arch::asm!("dsb sy", options(nostack, preserves_flags));
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_asm_dmb() {
        unsafe {
            core::arch::asm!("dmb sy", options(nostack, preserves_flags));
        }
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_asm_isb() {
        unsafe {
            core::arch::asm!("isb", options(nostack, preserves_flags));
        }
    }
}

#[cfg(all(feature = "freestanding", target_arch = "aarch64", target_os = "none"))]
core::arch::global_asm!(
    r#"
    .section .text.a64vec, "ax", @progbits
    .balign 16
    .global rnx_a64_common
rnx_a64_common:
    sub sp, sp, #256
    stp x0, x1, [sp, #0]
    stp x2, x3, [sp, #16]
    stp x4, x5, [sp, #32]
    stp x6, x7, [sp, #48]
    stp x8, x9, [sp, #64]
    stp x10, x11, [sp, #80]
    stp x12, x13, [sp, #96]
    stp x14, x15, [sp, #112]
    stp x16, x17, [sp, #128]
    stp x18, x19, [sp, #144]
    stp x20, x21, [sp, #160]
    stp x22, x23, [sp, #176]
    stp x24, x25, [sp, #192]
    stp x26, x27, [sp, #208]
    stp x28, x29, [sp, #224]
    str x30, [sp, #240]
    bl rnx_a64_exception
    ldp x0, x1, [sp, #0]
    ldp x2, x3, [sp, #16]
    ldp x4, x5, [sp, #32]
    ldp x6, x7, [sp, #48]
    ldp x8, x9, [sp, #64]
    ldp x10, x11, [sp, #80]
    ldp x12, x13, [sp, #96]
    ldp x14, x15, [sp, #112]
    ldp x16, x17, [sp, #128]
    ldp x18, x19, [sp, #144]
    ldp x20, x21, [sp, #160]
    ldp x22, x23, [sp, #176]
    ldp x24, x25, [sp, #192]
    ldp x26, x27, [sp, #208]
    ldp x28, x29, [sp, #224]
    ldr x30, [sp, #240]
    add sp, sp, #256
    eret
    "#
);

#[cfg(all(feature = "freestanding", target_arch = "aarch64", target_os = "none"))]
pub(crate) fn install() {
    a64_impl::install();
}

#[cfg(not(feature = "freestanding"))]
pub(crate) fn install() {}

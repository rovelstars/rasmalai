// Freestanding skeleton: real common, stub modules return type-default stubs.
#[allow(unused)]

// QEMU direct kernel boot enters XEN_ELFNOTE_PHYS32_ENTRY in 32-bit protected
// mode. The trampoline identity-maps the first 1 GiB with a single huge page,
// switches to long mode, installs a stack, and calls the 64-bit runtime entry.
// This image is non-PIE at 0x400000, so physical and virtual addresses agree.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
core::arch::global_asm!(
    r#"
    .section .note.Xen, "a", @note
    .balign 4
    .long 4
    .long 4
    .long 18
    .ascii "Xen\0"
    .long rnx_pvh_start32
    .previous

    .section .data.pvh, "aw", @progbits
    .balign 4096
    rnx_pvh_pml4:
    .quad rnx_pvh_pdpt + 3
    .balign 4096
    rnx_pvh_pdpt:
    .quad 0x0000000000000083
    .zero 4096 - 8
    .balign 16
    rnx_pvh_gdt:
    .quad 0
    .quad 0x00af9a000000ffff
    .quad 0x00cf92000000ffff
    .quad 0x00cf9a000000ffff
    rnx_pvh_gdt_end:
    rnx_pvh_gdt_ptr:
    .word rnx_pvh_gdt_end - rnx_pvh_gdt - 1
    .long rnx_pvh_gdt
    .balign 16
    rnx_pvh_stack:
    .zero 16384
    rnx_pvh_stack_top:

    .section .text.pvh, "ax", @progbits
    .balign 16
    .global rnx_pvh_start32
    rnx_pvh_start32:
    .code32
    cli
    cld
    lgdt [rnx_pvh_gdt_ptr]
    lea eax, [rnx_pvh_pml4]
    mov cr3, eax
    mov ecx, 0xc0000080
    rdmsr
    or eax, 0x100
    wrmsr
    mov eax, cr4
    or eax, 0x620
    mov cr4, eax
    mov eax, cr0
    or eax, 0x80000021
    mov cr0, eax
    push 0x8
    lea eax, [rnx_pvh_start64]
    push eax
    retf
    rnx_pvh_start64:
    .code64
    lea rsp, [rnx_pvh_stack_top]
    xor ebp, ebp
    fninit
    call _start
    hlt
    "#
);

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
core::arch::global_asm!(
    r#"
    .section .text.entry, "ax", @progbits
    .balign 4
    .global _start
    .type _start, @function
_start:
    mov x0, #0x300000
    mrs x1, CPACR_EL1
    orr x1, x1, x0
    msr CPACR_EL1, x1
    mov x0, #0xf
    msr ICC_SRE_EL1, x0
    isb
    mrs x0, CurrentEL
    cmp x0, #8
    b.lt rnx_a64_at_el1
    mov x0, #0x3c5
    msr SPSR_EL2, x0
    adr x0, rnx_a64_at_el1
    msr ELR_EL2, x0
    eret
rnx_a64_at_el1:
    adrp x0, rnx_a64_stack_top
    add x0, x0, :lo12:rnx_a64_stack_top
    mov sp, x0
    b rnx_a64_start
    .section .bss.rnx_stack, "aw", @nobits
    .balign 16
rnx_a64_stack:
    .zero 16384
rnx_a64_stack_top:
    "#
);

pub mod bump {
    pub(crate) use alloc::alloc::{GlobalAlloc, Layout};
    pub(crate) use core::sync::atomic::{AtomicUsize, Ordering};

    #[repr(align(16))]
    struct BumpArena([core::mem::MaybeUninit<u8>; 256 * 1024]);
    static mut ARENA: BumpArena = BumpArena([core::mem::MaybeUninit::uninit(); 256 * 1024]);
    static ARENA_OFF: AtomicUsize = AtomicUsize::new(0);

    pub(crate) fn bump_alloc_layout(layout: Layout) -> *mut u8 {
        if layout.size() == 0 || layout.align() == 0 {
            return core::ptr::null_mut();
        }
        loop {
            let off = ARENA_OFF.load(Ordering::Relaxed);
            let start = off.wrapping_add(layout.align() - 1) & !(layout.align() - 1);
            let end = match start.checked_add(layout.size()) {
                Some(v) => v,
                None => return core::ptr::null_mut(),
            };
            if end > 256 * 1024 {
                return core::ptr::null_mut();
            }
            if ARENA_OFF
                .compare_exchange_weak(off, end, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
            {
                let base = unsafe { core::ptr::addr_of_mut!(ARENA) as *mut u8 };
                return unsafe { base.add(start) };
            }
        }
    }

    struct FreestandingAlloc;
    #[global_allocator]
    static GLOBAL_ALLOC: FreestandingAlloc = FreestandingAlloc;
    unsafe impl GlobalAlloc for FreestandingAlloc {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            crate::common::ALLOC_EVER_DISPATCHED.store(true, Ordering::SeqCst);
            unsafe { crate::common::alloc_dispatch(crate::common::active_hook(), layout) }
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            let _ = unsafe {
                crate::common::free_dispatch(
                    crate::common::active_hook(),
                    ptr,
                    layout.size(),
                    layout.align(),
                )
            };
        }
    }

    unsafe extern "C" {
        fn main(argc: i32, argv: *const *const u8) -> i32;
    }

    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
    #[inline(always)]
    pub(crate) fn outb(port: u16, value: u8) {
        unsafe {
            core::arch::asm!("out dx, al", in("dx") port, in("al") value, options(nostack, preserves_flags));
        }
    }

    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
    pub(crate) fn serial_puts(bytes: &[u8]) {
        for &b in bytes {
            outb(0x3f8, b);
        }
    }

    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
    fn debug_exit(code: u32) {
        unsafe {
            core::arch::asm!("out dx, eax", in("dx") 0xf4u16, in("eax") code, options(nostack, preserves_flags));
        }
    }

    #[cfg_attr(
        all(target_arch = "aarch64", target_os = "none"),
        unsafe(export_name = "rnx_a64_start")
    )]
    #[cfg_attr(
        all(not(all(target_arch = "aarch64", target_os = "none")), not(test)),
        unsafe(export_name = "_start")
    )]
    pub extern "C" fn boot_entry() -> ! {
        unsafe {
            #[cfg(all(target_arch = "x86_64", target_os = "none"))]
            serial_puts(b"rnx-fs: _start\n");
            crate::interrupt::install();
            crate::io::rnx_init(0, core::ptr::null());
            #[cfg(all(target_arch = "x86_64", target_os = "none"))]
            serial_puts(b"rnx-fs: init -> main\n");
            let code = main(0, core::ptr::null());
            #[cfg(all(target_arch = "x86_64", target_os = "none"))]
            {
                serial_puts(b"rnx-fs: main -> ");
                let mut buf = *b"00000000\n";
                let mut n = code as u32;
                for i in (0..8).rev() {
                    buf[i] = b'0' + (n & 0xf) as u8;
                    n >>= 4;
                }
                serial_puts(&buf);
                debug_exit(code as u32);
            }
        }
        loop {}
    }

    #[cfg(any(target_os = "none", all(feature = "freestanding", not(test))))]
    #[panic_handler]
    fn freestanding_panic_handler(_info: &core::panic::PanicInfo) -> ! {
        loop {}
    }
}

#[allow(unused)]
pub mod reactor {
use alloc::string::{String, ToString};
use alloc::vec::Vec;
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_register(_closure: u64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_register3(_closure: u64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_signal(_task: i64, _value: u64, _err: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_signal_error(
    _task: i64,
    _value: u64,
    _err: i64,
    _error: i64,
) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_after(_task: i64, _ms: i64, _value: u64, _err: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_drain(_max: i64) -> i64 {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_cancel(_id: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_poke() -> i64 {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sched_wait_activity(_timeout_ms: i64) -> i64 {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_future_start(
    _poll_task: i64,
    _done_task: i64,
    _ptr: i64,
    _poll_fn: i64,
    _drop_fn: i64,
) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_future_poll(_id: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_future_cancel(_id: i64) -> i64 {
    -1
}

// Parity with host_items (collections.rs rnx_async_reject): resolve the error
// handle, and when a reason is present store it as the pending error so
// rnx_error_take answers it. This writes the SAME pending-error state the floor's
// rnx_error_take reads (collections freestanding_floor PENDING_ERROR_FS /
// PENDING_ERROR_HANDLE_FS via set_pending_error), not a duplicate, so a freestanding
// reject and rnx_error_take round-trip the reason encoding exactly as the host does.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_async_reject(reason: *const u8, error: i64) -> i64 {
    let handle = super::super::collections::resolve_error_handle(error);
    if !reason.is_null() {
        super::super::collections::set_pending_error(&super::super::common::native_str(reason), handle);
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_error_take_last() -> i64 {
    super::error::LAST_SYNC_HANDLE_FS.with_mut(|last| {
        let old = *last;
        *last = 0;
        old
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_error_ingest(record: *const ()) -> i64 {
    super::error::do_ingest(record as *const super::error::RnxErrorRecord)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_error_message(handle: i64) -> *mut u8 {
    let text = super::error::error_message_text(handle);
    unsafe { super::super::string::rnx_string_from_utf8(text.as_ptr(), text.len()) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_error_location(handle: i64) -> *mut u8 {
    let text = super::error::error_location_text(handle);
    unsafe { super::super::string::rnx_string_from_utf8(text.as_ptr(), text.len()) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_error_backtrace(handle: i64) -> *mut u8 {
    let text = super::error::error_backtrace_text(handle);
    unsafe { super::super::string::rnx_string_from_utf8(text.as_ptr(), text.len()) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_error_kind(handle: i64) -> i64 {
    super::error::error_kind(handle)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_error_origin(handle: i64) -> i64 {
    super::error::error_origin(handle)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_error_frame_count(handle: i64) -> i64 {
    super::error::error_frame_count(handle)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_error_record_release(handle: i64) -> i64 {
    super::error::do_release(handle)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_bind_connect(_handle: i64, _task: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_bind_recv(_handle: i64, _max: i64, _task: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_bind_send(_handle: i64, _byte: i64, _task: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_bind_recv_buf(
    _handle: i64,
    _buf: i64,
    _off: i64,
    _len: i64,
    _task: i64,
    _timeout_ms: i64,
) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_bind_send_buf(
    _handle: i64,
    _buf: i64,
    _off: i64,
    _len: i64,
    _task: i64,
    _timeout_ms: i64,
) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_cancel_task(_task: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_bind_accept(_handle: i64, _task: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_bind_dns(_slot: i64, _task: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_enqueue_bound(_op: i64, _handle: i64, _max: i64, _payload: *const u8, _payload_len: i64, _recv_buf: i64, _buf_off: i64, _buf_len: i64, _timeout_ms: i64, _task: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_submit_park(_op: i64, _handle: i64, _max: i64, _payload: *const u8, _payload_len: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_direct_send_buf(_handle: i64, _buf: i64, _off: i64, _len: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_bind_existing(_kind: i64, _id: i64, _task: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_table_recv_get(_handle: i64, _idx: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_table_recv_array(_handle: i64, _n: i64) -> *mut u8 {
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_table_close(_handle: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_table_error_text(_handle: i64) -> *mut u8 {
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_table_take_error(_handle: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_table_listener_port(_handle: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_table_listener_close(_handle: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_table_dns_get(_slot: i64) -> *mut u8 {
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_table_dns_error(_slot: i64) -> *mut u8 {
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_park_accept(_slot: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_park_dns(_slot: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_adopt_fd(_fd: i64, _kind: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_note_error(_msg: *const u8) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_dns_resolve_ip(_host: *const u8) -> *mut u8 {
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_dns_entry_start() -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_dns_entry_complete(
    _slot: i64,
    _ip: *const u8,
    _err: *const u8,
) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_pending_start() -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_pending_fail(_handle: i64, _msg: *const u8) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_pending_succeed(_handle: i64, _fd: i64) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_dns_submit(_slot: i64, _host: *const u8) -> i64 {
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_reactor_perform_pending_connect(
    _handle: i64,
    _host: *const u8,
    _port: i64,
) -> i64 {
    -1
}

pub fn net_connect_start(_host: &str, _port: i64) -> i64 {
    -1
}

static LISTENER_FAILED: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

pub fn net_take_error(_handle: i64) -> i64 {
    -1
}

pub fn net_connect_wait(_handle: i64) -> i64 {
    -1
}

pub fn net_recv_or_wait(_handle: i64, _max: i64) -> i64 {
    -1
}

pub fn net_send_or_wait(_handle: i64, _byte: i64) -> i64 {
    -1
}

pub fn net_send_buf(_handle: i64, _data: Vec<u8>) -> i64 {
    -1
}

pub fn net_recv_take(_handle: i64, _n: i64) -> Vec<u8> {
    Vec::new()
}

pub fn net_recv_get(_handle: i64, _idx: i64) -> i64 {
    -1
}

pub fn net_error_text(_handle: i64) -> String {
    if LISTENER_FAILED.swap(false, core::sync::atomic::Ordering::SeqCst) {
        return "Server sockets are unsupported in WebAssembly".to_string();
    }
    "networking is not supported on this target".to_string()
}

pub fn net_close(_handle: i64) -> i64 {
    -1
}

pub fn net_listener_bind_reuseport(_host: &str, _port: i64) -> i64 {
    net_listener_bind(_host, _port)
}

pub fn net_listener_bind(_host: &str, _port: i64) -> i64 {
    LISTENER_FAILED.store(true, core::sync::atomic::Ordering::SeqCst);
    -1
}

pub fn net_listener_port(_handle: i64) -> i64 {
    -1
}

pub fn net_listener_accept_start(_handle: i64) -> i64 {
    -1
}

pub fn net_listener_accept_wait(_slot: i64) -> i64 {
    -1
}

pub fn net_listener_close(_handle: i64) -> i64 {
    -1
}

pub fn dns_lookup_start(_host: &str) -> i64 {
    -1
}

pub fn dns_lookup_wait(_slot: i64) -> i64 {
    -1
}

pub fn dns_lookup_get(_slot: i64) -> String {
    String::new()
}

pub fn dns_lookup_error(_slot: i64) -> String {
    "DNS resolution is unsupported in WebAssembly".to_string()
}

pub mod tls {
use alloc::string::{String, ToString};
use alloc::vec::Vec;
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_reactor_bind_handshake(_handle: i64, _task: i64) -> i64 {
        -1
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_reactor_bind_tls_recv(_handle: i64, _max: i64, _task: i64) -> i64 {
        -1
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn __rnx_reactor_bind_tls_send(_handle: i64, _byte: i64, _task: i64) -> i64 {
        -1
    }

    pub fn tls_connect_start(_tcp_handle: i64, _domain: &str) -> i64 {
        -1
    }

    pub fn tls_handshake_start(_handle: i64) -> i64 {
        -1
    }

    pub fn tls_handshake_wait(_slot: i64) -> i64 {
        -1
    }

    pub fn tls_recv_or_wait(_handle: i64, _max: i64) -> i64 {
        -1
    }

    pub fn tls_send_or_wait(_handle: i64, _byte: i64) -> i64 {
        -1
    }

    pub fn tls_recv_get(_handle: i64, _idx: i64) -> i64 {
        -1
    }

    pub fn tls_recv_take(_handle: i64, _n: i64) -> Vec<u8> {
        Vec::new()
    }

    pub fn tls_send_buf(_handle: i64, _data: Vec<u8>) -> i64 {
        -1
    }

    pub fn flush_all_tls_writes(_inner: &()) {
    }

    pub fn tls_error_text(_handle: i64) -> String {
        "TLS is not supported on this target".to_string()
    }

    pub fn tls_close(_handle: i64) -> i64 {
        -1
    }
}

}

#[allow(unused)]
pub mod scheduler {}
#[allow(unused)]
pub mod json_scanner {}
#[allow(unused)]
pub mod json_tape {}
#[allow(unused)]
pub mod guard { pub fn guard_install() {} }

#[allow(unused)]
pub mod futures {

}

#[allow(unused)]
pub mod error {
use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};

use super::super::collections::SpinMutex;

#[repr(C)]
pub struct RnxForeignStr {
    pub ptr: *const u8,
    pub len: usize,
}

#[repr(C)]
pub struct RnxErrorRecord {
    pub abi: u32,
    pub kind: u32,
    pub origin: u32,
    pub flags: u32,
    pub message: RnxForeignStr,
    pub location: RnxForeignStr,
    pub backtrace: RnxForeignStr,
    pub frame_count: u32,
    pub reserved0: u32,
    pub reserved1: u64,
}

pub const RNX_ERROR_ABI_MAGIC: u32 = 0x524E_5800;
pub const RNX_ERROR_ABI_VERSION: u32 = 1;
pub const RNX_ERROR_ABI: u32 = RNX_ERROR_ABI_MAGIC | RNX_ERROR_ABI_VERSION;
pub const RNX_ERROR_MAX_MESSAGE: usize = 8192;
pub const RNX_ERROR_MAX_LOCATION: usize = 512;
pub const RNX_ERROR_MAX_BACKTRACE: usize = 32768;
pub const RNX_ERROR_MAX_FRAMES: u32 = 64;
pub const RNX_ERROR_MAX_RECORDS: usize = 256;

pub(crate) struct StoredError {
    pub(crate) kind: u32,
    pub(crate) origin: u32,
    pub(crate) message: String,
    pub(crate) location: String,
    pub(crate) backtrace: String,
    pub(crate) frame_count: u32,
}

pub(crate) static TABLE_FS: SpinMutex<BTreeMap<i64, StoredError>> = SpinMutex::new(BTreeMap::new());
pub(crate) static NEXT_HANDLE_FS: SpinMutex<i64> = SpinMutex::new(1);
pub(crate) static LAST_HANDLE_FS: SpinMutex<i64> = SpinMutex::new(0);
pub(crate) static LAST_SYNC_HANDLE_FS: SpinMutex<i64> = SpinMutex::new(0);

pub(crate) fn copy_str(field: &RnxForeignStr, cap: usize) -> Option<(String, bool)> {
    if field.len == 0 {
        return Some((String::new(), false));
    }
    if field.ptr.is_null() {
        return None;
    }
    let bytes = unsafe { core::slice::from_raw_parts(field.ptr, field.len) };
    let mut text = String::from_utf8_lossy(bytes).into_owned();
    if text.len() <= cap {
        return Some((text, false));
    }
    let mut end = cap;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    Some((text, true))
}

pub(crate) fn do_ingest(record: *const RnxErrorRecord) -> i64 {
    if record.is_null() {
        return 0;
    }
    let record = unsafe { &*record };
    if record.abi != RNX_ERROR_ABI {
        return 0;
    }
    let (message, _) = match copy_str(&record.message, RNX_ERROR_MAX_MESSAGE) {
        Some(value) => value,
        None => return 0,
    };
    let (location, _) = match copy_str(&record.location, RNX_ERROR_MAX_LOCATION) {
        Some(value) => value,
        None => return 0,
    };
    let (backtrace, _) = match copy_str(&record.backtrace, RNX_ERROR_MAX_BACKTRACE) {
        Some(value) => value,
        None => return 0,
    };
    let stored = StoredError {
        kind: record.kind,
        origin: record.origin,
        message,
        location,
        backtrace,
        frame_count: record.frame_count.min(RNX_ERROR_MAX_FRAMES),
    };
    let handle = loop {
        let id = NEXT_HANDLE_FS.with_mut(|next| {
            let id = *next;
            *next = next.wrapping_add(1);
            id
        });
        if id > 0 {
            break id;
        }
    };
    TABLE_FS.with_mut(|map| {
        if map.len() >= RNX_ERROR_MAX_RECORDS
            && let Some(oldest) = map.keys().next().copied()
        {
            map.remove(&oldest);
        }
        map.insert(handle, stored);
    });
    LAST_HANDLE_FS.with_mut(|last| *last = handle);
    handle
}

pub(crate) fn with_error<T>(handle: i64, f: impl FnOnce(&StoredError) -> T) -> Option<T> {
    if handle <= 0 {
        return None;
    }
    TABLE_FS.with(|map| map.get(&handle).map(f))
}

pub(crate) fn do_release(handle: i64) -> i64 {
    if handle <= 0 {
        return 0;
    }
    let mut released = false;
    TABLE_FS.with_mut(|map| {
        released = map.remove(&handle).is_some();
    });
    if released && LAST_HANDLE_FS.with(|last| *last == handle) {
        LAST_HANDLE_FS.with_mut(|last| *last = 0);
    }
    i64::from(released)
}

pub(crate) fn error_message_text(handle: i64) -> String {
    with_error(handle, |e| e.message.clone()).unwrap_or_default()
}

pub(crate) fn error_location_text(handle: i64) -> String {
    with_error(handle, |e| e.location.clone()).unwrap_or_default()
}

pub(crate) fn error_backtrace_text(handle: i64) -> String {
    with_error(handle, |e| e.backtrace.clone()).unwrap_or_default()
}

pub(crate) fn error_kind(handle: i64) -> i64 {
    with_error(handle, |e| e.kind as i64).unwrap_or(0)
}

pub(crate) fn error_origin(handle: i64) -> i64 {
    with_error(handle, |e| e.origin as i64).unwrap_or(0)
}

pub(crate) fn error_frame_count(handle: i64) -> i64 {
    with_error(handle, |e| e.frame_count as i64).unwrap_or(0)
}

#[unsafe(no_mangle)]
pub extern "C" fn rnx_error_stash_last(handle: i64) {
    LAST_SYNC_HANDLE_FS.with_mut(|last| *last = handle);
}

}

#[allow(unused)]
pub mod string {
pub(crate) fn str_from_bytes(bytes: &[u8]) -> *mut u8 { let out = crate::common::str_alloc(bytes.len()); if !out.is_null() { unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), out.add(crate::common::STR_HEADER), bytes.len()); } } out }

}

#[allow(unused)]
pub mod sync {
use super::super::collections::SpinMutex;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;

// Defer stack (host DEFER_STACK): a single-threaded stack of deferred ids.
// pop on empty answers u64::MAX exactly as the host does (the floor previously
// answered 0, a silent-drop divergence).
static DEFER_STACK_FS: SpinMutex<Vec<u64>> = SpinMutex::new(Vec::new());

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_defer_push(id: u64) {
    DEFER_STACK_FS.with_mut(|s| s.push(id));
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_defer_pop() -> u64 {
    DEFER_STACK_FS.with_mut(|s| s.pop().unwrap_or(u64::MAX))
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_defer_len() -> u64 {
    DEFER_STACK_FS.with(|s| s.len() as u64)
}

// Atomic-by-id registry (host atomic_cell sharded AtomicI64): single-threaded
// id -> value. fetch_add returns the previous value (host AtomicI64 semantics);
// get on an unset id answers 0; cas compares against the current (0 if unset).
// The floor previously no-opped these (get -> 0, set ignored, fetch_add -> 0,
// cas -> false), so AtomicInt.byId round-trips were broken on freestanding.
static ATOMICS_FS: SpinMutex<BTreeMap<i64, i64>> = SpinMutex::new(BTreeMap::new());

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_sync_atomic_get(id: i64) -> i64 {
    ATOMICS_FS.with(|m| m.get(&id).copied().unwrap_or(0))
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_sync_atomic_set(id: i64, val: i64) {
    ATOMICS_FS.with_mut(|m| {
        m.insert(id, val);
    });
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_sync_atomic_fetch_add(id: i64, delta: i64) -> i64 {
    ATOMICS_FS.with_mut(|m| {
        let entry = m.entry(id).or_insert(0);
        let prev = *entry;
        *entry = prev.wrapping_add(delta);
        prev
    })
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_sync_atomic_cas(id: i64, expected: i64, new_val: i64) -> bool {
    ATOMICS_FS.with_mut(|m| {
        let cur = m.get(&id).copied().unwrap_or(0);
        if cur == expected {
            m.insert(id, new_val);
            true
        } else {
            false
        }
    })
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_ptr_atomic_load_i64(addr: i64) -> i64 {
    #[cfg(target_has_atomic = "64")]
    {
        unsafe {
            core::sync::atomic::AtomicI64::from_ptr(addr as *mut i64)
                .load(core::sync::atomic::Ordering::SeqCst)
        }
    }
    #[cfg(not(target_has_atomic = "64"))]
    {
        let _ = addr;
        0
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_ptr_atomic_store_i64(addr: i64, val: i64) {
    #[cfg(target_has_atomic = "64")]
    unsafe {
        core::sync::atomic::AtomicI64::from_ptr(addr as *mut i64)
            .store(val, core::sync::atomic::Ordering::SeqCst)
    }
    #[cfg(not(target_has_atomic = "64"))]
    {
        let _ = (addr, val);
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_ptr_atomic_fetch_add_i64(addr: i64, delta: i64) -> i64 {
    #[cfg(target_has_atomic = "64")]
    {
        unsafe {
            core::sync::atomic::AtomicI64::from_ptr(addr as *mut i64)
                .fetch_add(delta, core::sync::atomic::Ordering::SeqCst)
        }
    }
    #[cfg(not(target_has_atomic = "64"))]
    {
        let _ = (addr, delta);
        0
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_ptr_atomic_cas_i64(addr: i64, expected: i64, new_val: i64) -> bool {
    #[cfg(target_has_atomic = "64")]
    {
        unsafe {
            core::sync::atomic::AtomicI64::from_ptr(addr as *mut i64)
                .compare_exchange(
                    expected,
                    new_val,
                    core::sync::atomic::Ordering::SeqCst,
                    core::sync::atomic::Ordering::SeqCst,
                )
                .is_ok()
        }
    }
    #[cfg(not(target_has_atomic = "64"))]
    {
        let _ = (addr, expected, new_val);
        false
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_ptr_atomic_load_i8(addr: i64) -> i64 {
    #[cfg(target_has_atomic = "8")]
    {
        unsafe {
            let v = core::sync::atomic::AtomicI8::from_ptr(addr as *mut i8)
                .load(core::sync::atomic::Ordering::SeqCst);
            (v as u8) as i64
        }
    }
    #[cfg(not(target_has_atomic = "8"))]
    {
        let _ = addr;
        0
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_ptr_atomic_store_i8(addr: i64, val: i64) {
    #[cfg(target_has_atomic = "8")]
    unsafe {
        core::sync::atomic::AtomicI8::from_ptr(addr as *mut i8)
            .store(val as i8, core::sync::atomic::Ordering::SeqCst)
    }
    #[cfg(not(target_has_atomic = "8"))]
    {
        let _ = (addr, val);
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_ptr_atomic_fetch_add_i8(addr: i64, delta: i64) -> i64 {
    #[cfg(target_has_atomic = "8")]
    {
        unsafe {
            let prev = core::sync::atomic::AtomicI8::from_ptr(addr as *mut i8)
                .fetch_add(delta as i8, core::sync::atomic::Ordering::SeqCst);
            (prev as u8) as i64
        }
    }
    #[cfg(not(target_has_atomic = "8"))]
    {
        let _ = (addr, delta);
        0
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_ptr_atomic_cas_i8(addr: i64, expected: i64, new_val: i64) -> bool {
    #[cfg(target_has_atomic = "8")]
    {
        unsafe {
            core::sync::atomic::AtomicI8::from_ptr(addr as *mut i8)
                .compare_exchange(
                    expected as i8,
                    new_val as i8,
                    core::sync::atomic::Ordering::SeqCst,
                    core::sync::atomic::Ordering::SeqCst,
                )
                .is_ok()
        }
    }
    #[cfg(not(target_has_atomic = "8"))]
    {
        let _ = (addr, expected, new_val);
        false
    }
}
// Channel registry (host SYNC_CHANNELS Arc<ChannelQueue>): single-threaded FIFO
// queues of raw/heap items. send retains the value (host rnx_any_retain for a raw
// value, rnx_retain for a heap pointer); a Str heap item boxes as any on recv
// (host rnx_any_box(TAG_STR, bits)); try_recv unboxes and releases the popped
// value (empty -> -1, host); drop releases each item with its typed release. The
// floor previously no-opped every channel call, so Channel send/recv round-trips
// were broken on freestanding. recv on an empty queue answers 0: single-threaded
// there is no sender to wake, where the host cv.wait would block forever.
enum HeapKindFs {
    Str,
    Obj { size: usize, dtor: usize },
    Arr { elem_size: usize, elem_dtor: usize },
}

enum ChanItemFs {
    Raw(i64),
    Heap { addr: usize, kind: HeapKindFs },
}

static CHANNELS_FS: SpinMutex<BTreeMap<i64, VecDeque<ChanItemFs>>> = SpinMutex::new(BTreeMap::new());

fn as_dtor_fs(addr: usize) -> Option<unsafe extern "C" fn(*mut u8)> {
    if addr == 0 {
        None
    } else {
        Some(unsafe { core::mem::transmute::<usize, unsafe extern "C" fn(*mut u8)>(addr) })
    }
}

fn chan_item_value(item: &ChanItemFs) -> i64 {
    match item {
        ChanItemFs::Raw(v) => *v,
        ChanItemFs::Heap { addr, .. } => *addr as i64,
    }
}

fn chan_release_typed(item: &ChanItemFs) {
    match item {
        ChanItemFs::Raw(v) => unsafe { super::super::collections::rnx_any_release(*v as u64) },
        ChanItemFs::Heap { addr, kind } => {
            let ptr = *addr as *mut u8;
            unsafe {
                match kind {
                    HeapKindFs::Str => super::super::string::rnx_release_str(ptr),
                    HeapKindFs::Obj { size, dtor } => {
                        super::super::common::rnx_release(ptr, *size, as_dtor_fs(*dtor))
                    }
                    HeapKindFs::Arr { elem_size, elem_dtor } => {
                        super::super::collections::rnx_release_array(ptr, *elem_size, as_dtor_fs(*elem_dtor))
                    }
                }
            }
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_sync_channel_send(id: i64, val: i64) {
    unsafe { super::super::collections::rnx_any_retain(val as u64) };
    CHANNELS_FS.with_mut(|m| {
        m.entry(id).or_insert_with(VecDeque::new).push_back(ChanItemFs::Raw(val));
    });
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_sync_channel_send_str(id: i64, ptr: *mut u8) {
    unsafe { super::super::common::rnx_retain(ptr) };
    CHANNELS_FS.with_mut(|m| {
        m.entry(id)
            .or_insert_with(VecDeque::new)
            .push_back(ChanItemFs::Heap { addr: ptr as usize, kind: HeapKindFs::Str });
    });
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_sync_channel_send_obj(
    id: i64,
    ptr: *mut u8,
    size: usize,
    dtor: usize,
) {
    unsafe { super::super::common::rnx_retain(ptr) };
    CHANNELS_FS.with_mut(|m| {
        m.entry(id)
            .or_insert_with(VecDeque::new)
            .push_back(ChanItemFs::Heap { addr: ptr as usize, kind: HeapKindFs::Obj { size, dtor } });
    });
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_sync_channel_send_array(
    id: i64,
    ptr: *mut u8,
    elem_size: usize,
    elem_dtor: usize,
) {
    unsafe { super::super::common::rnx_retain(ptr) };
    CHANNELS_FS.with_mut(|m| {
        m.entry(id)
            .or_insert_with(VecDeque::new)
            .push_back(ChanItemFs::Heap { addr: ptr as usize, kind: HeapKindFs::Arr { elem_size, elem_dtor } });
    });
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_sync_channel_recv(id: i64) -> i64 {
    let item = CHANNELS_FS.with_mut(|m| m.get_mut(&id).and_then(|q| q.pop_front()));
    match item {
        Some(ChanItemFs::Heap { addr, kind: HeapKindFs::Str }) => {
            unsafe { super::super::collections::rnx_any_box(super::super::common::TAG_STR, addr as u64) as i64 }
        }
        Some(ChanItemFs::Raw(v)) => v,
        Some(ChanItemFs::Heap { addr, .. }) => addr as i64,
        None => 0,
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_sync_channel_try_recv(id: i64) -> i64 {
    let item = CHANNELS_FS.with_mut(|m| m.get_mut(&id).and_then(|q| q.pop_front()));
    match item {
        Some(item) => {
            let v = chan_item_value(&item);
            let out = unsafe { super::super::collections::rnx_any_unbox(v as u64) as i64 };
            unsafe { super::super::collections::rnx_any_release(v as u64) };
            out
        }
        None => -1,
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_sync_channel_drop(id: i64) {
    CHANNELS_FS.with_mut(|m| {
        if let Some(q) = m.get_mut(&id) {
            while let Some(item) = q.pop_front() {
                chan_release_typed(&item);
            }
        }
    });
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_sync_channel_len(id: i64) -> i64 {
    CHANNELS_FS.with(|m| m.get(&id).map(|q| q.len() as i64).unwrap_or(0))
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_mutex_lock(id: i64) {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_sync_evict(id: i64) {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_mutex_unlock(id: i64) {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_mutex_try_lock(id: i64) -> bool { false }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_rwlock_read_lock(id: i64) {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_rwlock_read_unlock(id: i64) {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_rwlock_write_lock(id: i64) {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_rwlock_write_unlock(id: i64) {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_rwlock_try_read_lock(id: i64) -> bool { false }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_rwlock_try_write_lock(id: i64) -> bool { false }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_condvar_wait(cv_id: i64, mutex_id: i64) {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_condvar_wait_timeout(cv_id: i64, mutex_id: i64, millis: i64) -> bool { false }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_condvar_notify_one(cv_id: i64) {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_condvar_notify_all(cv_id: i64) {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_barrier_wait(id: i64, threshold: i64) -> bool { false }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_thread_pool_init(id: i64, num_workers: i64) {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_thread_pool_submit(id: i64, entry: usize, arg: i64, has_arg: i64) {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_thread_pool_submit_handle(
    id: i64,
    entry: usize,
    arg: i64,
    has_arg: i64,
    ret_tag: u32,
) -> *mut u8 { core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_thread_pool_submit_closure(
    id: i64,
    bbox: usize,
    arg: i64,
    has_arg: i64,
    ret_tag: u32,
) -> *mut u8 { core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_thread_pool_parallel_closure(
    id: i64,
    bbox: usize,
    start: i64,
    end: i64,
    chunk: i64,
) {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_thread_pool_parallel_for(
    id: i64,
    entry: usize,
    start: i64,
    end: i64,
    chunk: i64,
) {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_thread_pool_join(id: i64) {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_thread_pool_shutdown(id: i64) {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_thread_spawn(
    entry_fn: unsafe extern "C" fn(*mut u8) -> *mut u8,
    _arg: *mut u8,
) -> i64 { -1 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_thread_join(handle: i64) -> u64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_thread_spawn_closure(box_ptr: *mut u8, ret_tag: u32) -> i64 { -1 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_thread_join_val(handle: i64) -> u64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_thread_join_err(handle: i64) -> *mut u8 { core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_task_await_val(handle: *mut u8) -> u64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_task_await_err(handle: *mut u8) -> *mut u8 { core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_task_tag(handle: *mut u8) -> u32 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_pool_new(num_workers: i64) -> i64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_stack_check() -> i64 { 0 }
}

#[allow(unused)]
pub mod collections {
}

#[allow(unused)]
pub mod pretty {
use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::super::collections::{
    any_box_addr, arr_len, gmap_live_ptr, gmap_state, heap_kind_of, rnx_any_release, rnx_array_get,
    rnx_array_new, rnx_array_push, rnx_obj_class, type_name_get, ANY_BOX_BOOL, ANY_BOX_FLOAT,
    ANY_BOX_INT, ANY_BOX_MASK, ANY_BOX_STR, ANY_BOX_UINT, HEAP_ARRAY, HEAP_BOX, HEAP_ENUM,
    HEAP_OBJ, HEAP_STR, SpinMutex,
};
use super::super::common::{
    alloc_str, fmt_float, fmt_float_into, native_str, str_bytes, TAG_BOOL, TAG_FLOAT, TAG_INT,
    TAG_STR, TAG_UINT,
};

pub const PRETTY_MAX_DEPTH: usize = 3;

pub const KIND_INT: u64 = 1;
pub const KIND_BOOL: u64 = 2;
pub const KIND_FLOAT: u64 = 3;
pub const KIND_STR: u64 = 4;
pub const KIND_ANY: u64 = 5;
pub const KIND_ARRAY: u64 = 6;
pub const KIND_OBJ: u64 = 7;
pub const KIND_ENUM: u64 = 8;
pub const KIND_UINT: u64 = 10;

static ARRAY_KIND_FS: SpinMutex<BTreeMap<usize, (u64, u64)>> = SpinMutex::new(BTreeMap::new());
static CLASS_FIELDS_FS: SpinMutex<BTreeMap<u64, Arc<[(String, String)]>>> = SpinMutex::new(BTreeMap::new());
static ENUM_SCHEMA_FS: SpinMutex<BTreeMap<(u64, u64), Arc<(Arc<str>, Arc<[String]>)>>> = SpinMutex::new(BTreeMap::new());
static NAMESPACES_FS: SpinMutex<BTreeMap<u64, Arc<(Arc<str>, Arc<[(String, String)]>)>>> = SpinMutex::new(BTreeMap::new());

fn parse_pairs(desc: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for part in desc.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        match part.split_once(':') {
            Some((name, kind)) => out.push((name.trim().to_string(), kind.trim().to_string())),
            None => out.push((part.to_string(), String::new())),
        }
    }
    out
}

fn split_escaped(s: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some(o) => {
                    cur.push('\\');
                    cur.push(o);
                }
                None => cur.push('\\'),
            }
        } else if c == sep {
            out.push(cur);
            cur = String::new();
        } else {
            cur.push(c);
        }
    }
    out.push(cur);
    out
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('p') => out.push('|'),
                Some('s') => out.push(';'),
                Some('c') => out.push(':'),
                Some('m') => out.push(','),
                Some('e') => out.push('='),
                Some('\\') => out.push('\\'),
                Some(o) => {
                    out.push('\\');
                    out.push(o);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_note_array_kind(ptr: *mut u8, kind: u64, aux: u64) {
    if ptr.is_null() {
        return;
    }
    ARRAY_KIND_FS.with_mut(|m| {
        m.insert(ptr as usize, (kind, aux));
    });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_note_fields(idx: u64, desc: *const u8) {
    if desc.is_null() {
        return;
    }
    let fields = parse_pairs(&native_str(desc));
    CLASS_FIELDS_FS.with_mut(|m| {
        m.insert(idx, Arc::from(fields));
    });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_note_enum(_ptr: *mut u8, enu: u64, variant: u64, desc: *const u8) {
    if desc.is_null() {
        return;
    }
    let key = (enu, variant);
    if ENUM_SCHEMA_FS.with(|m| m.contains_key(&key)) {
        return;
    }
    let text = native_str(desc);
    let (name, kinds) = match text.split_once(':') {
        Some((n, rest)) => (n.trim().to_string(), rest.split(',').map(|s| s.trim().to_string()).collect()),
        None => (text.trim().to_string(), Vec::new()),
    };
    ENUM_SCHEMA_FS.with_mut(|m| {
        m.insert(key, Arc::new((Arc::<str>::from(name.as_str()), Arc::from(kinds))));
    });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_note_namespace(idx: u64, desc: *const u8) {
    if desc.is_null() {
        return;
    }
    let text = native_str(desc);
    let Some((alias, rest)) = text.split_once('|') else {
        return;
    };
    let mut exports = Vec::new();
    for part in split_escaped(rest, ',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let Some((name, kind)) = part.split_once(':') else {
            continue;
        };
        exports.push((unescape(name.trim()), kind.trim().to_string()));
    }
    NAMESPACES_FS.with_mut(|m| {
        m.insert(idx, Arc::new((Arc::<str>::from(unescape(alias.trim()).as_str()), Arc::from(exports))));
    });
}

pub(crate) fn pretty_untrack(ptr: usize) {
    ARRAY_KIND_FS.with_mut(|m| {
        m.remove(&ptr);
    });
}

fn array_kind_of(ptr: usize) -> Option<(u64, u64)> {
    ARRAY_KIND_FS.with(|m| m.get(&ptr).copied())
}

fn class_fields_of(idx: u64) -> Option<Arc<[(String, String)]>> {
    CLASS_FIELDS_FS.with(|m| m.get(&idx).cloned())
}

fn class_fields_position(idx: u64, field_name: &str) -> Option<usize> {
    CLASS_FIELDS_FS.with(|m| m.get(&idx).and_then(|fields| fields.iter().position(|(n, _)| n == field_name)))
}

fn class_fields_present(idx: u64) -> bool {
    CLASS_FIELDS_FS.with(|m| m.contains_key(&idx))
}

fn enum_schema_of(enu: u64, variant: u64) -> Option<Arc<(Arc<str>, Arc<[String]>)>> {
    ENUM_SCHEMA_FS.with(|m| m.get(&(enu, variant)).cloned())
}

fn enum_inst_of(ptr: usize) -> Option<(u64, u64)> {
    let word = read_word(ptr as *const u8, 8);
    if word & (1u64 << 63) == 0 {
        return None;
    }
    Some((word & !(1u64 << 63), read_word(ptr as *const u8, 16)))
}

fn namespace_of(idx: u64) -> Option<Arc<(Arc<str>, Arc<[(String, String)]>)>> {
    NAMESPACES_FS.with(|m| m.get(&idx).cloned())
}

fn short_name(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

fn box_payload(any: u64) -> Option<(u64, u64)> {
    let addr = any_box_addr(any)?;
    let payload = unsafe { ((addr as *const u8).add(8) as *const u64).read_unaligned() };
    Some((payload, any & ANY_BOX_MASK))
}

fn read_word(ptr: *const u8, off: usize) -> u64 {
    unsafe { (ptr.add(off) as *const u64).read_unaligned() }
}

fn dec_u64_str(mut v: u64, buf: &mut [u8; 20]) -> &str {
    let mut i = buf.len();
    if v == 0 {
        i -= 1;
        buf[i] = b'0';
    } else {
        while v > 0 {
            i -= 1;
            buf[i] = b'0' + (v % 10) as u8;
            v /= 10;
        }
    }
    unsafe { core::str::from_utf8_unchecked(&buf[i..]) }
}

fn dec_i64_str(v: i64, buf: &mut [u8; 20]) -> &str {
    let neg = v < 0;
    let mut mag = v.unsigned_abs();
    let mut i = buf.len();
    if mag == 0 {
        i -= 1;
        buf[i] = b'0';
    } else {
        while mag > 0 {
            i -= 1;
            buf[i] = b'0' + (mag % 10) as u8;
            mag /= 10;
        }
    }
    if neg {
        i -= 1;
        buf[i] = b'-';
    }
    unsafe { core::str::from_utf8_unchecked(&buf[i..]) }
}

struct Walker {
    color: bool,
    stack: Vec<usize>,
}

impl Walker {
    fn paint(&self, code: &str, text: &str, out: &mut String) {
        if self.color {
            out.push_str("\x1b[");
            out.push_str(code);
            out.push('m');
            out.push_str(text);
            out.push_str("\x1b[0m");
        } else {
            out.push_str(text);
        }
    }

    fn num(&self, text: &str, out: &mut String) {
        self.paint("36", text, out);
    }

    fn num_i64(&self, v: i64, out: &mut String) {
        let mut buf = [0u8; 20];
        let text = dec_i64_str(v, &mut buf);
        self.num(text, out);
    }

    fn num_u64(&self, v: u64, out: &mut String) {
        let mut buf = [0u8; 20];
        let text = dec_u64_str(v, &mut buf);
        self.num(text, out);
    }

    fn num_float(&self, v: f64, out: &mut String) {
        if self.color {
            out.push_str("\x1b[36m");
            fmt_float_into(v, out);
            out.push_str("\x1b[0m");
        } else {
            fmt_float_into(v, out);
        }
    }

    fn str_tok(&self, text: &str, out: &mut String) {
        self.paint("32", text, out);
    }

    fn boolean(&self, text: &str, out: &mut String) {
        self.paint("35", text, out);
    }

    fn key<F>(&mut self, render: F, out: &mut String)
    where
        F: FnOnce(&mut Walker, &mut String),
    {
        if self.color {
            self.color = false;
            out.push_str("\x1b[33m");
            render(self, out);
            self.color = true;
            out.push_str("\x1b[0m");
        } else {
            render(self, out);
        }
    }

    fn fmt_null(&self, out: &mut String) {
        self.boolean("null", out);
    }

    fn fmt_scalar_box(&self, payload: u64, marker: u64, out: &mut String) {
        match marker as u32 {
            x if x == ANY_BOX_INT as u32 => self.num_i64(payload as i64, out),
            x if x == ANY_BOX_UINT as u32 => self.num_u64(payload, out),
            x if x == ANY_BOX_BOOL as u32 => self.boolean(if payload & 1 != 0 { "true" } else { "false" }, out),
            x if x == ANY_BOX_FLOAT as u32 => self.num_float(f64::from_bits(payload), out),
            x if x == ANY_BOX_STR as u32 => {
                if payload == 0 {
                    self.fmt_null(out);
                } else {
                    self.str_tok(&String::from_utf8_lossy(str_bytes(payload as *const u8)), out);
                }
            }
            _ => {
                if payload == 0 {
                    self.fmt_null(out);
                } else {
                    self.str_tok(&String::from_utf8_lossy(str_bytes(payload as *const u8)), out);
                }
            }
        }
    }

    fn fmt_any(&mut self, bits: u64, depth: usize, out: &mut String) {
        if bits == 0 {
            self.fmt_null(out);
            return;
        }
        if let Some((payload, marker)) = box_payload(bits) {
            self.fmt_scalar_box(payload, marker, out);
            return;
        }
        if let Some(kind) = heap_kind_of(bits) {
            let ptr = bits as *mut u8;
            match kind {
                HEAP_STR => self.str_tok(&String::from_utf8_lossy(str_bytes(ptr as *const u8)), out),
                HEAP_ARRAY => self.fmt_array_ptr(ptr, depth, out),
                HEAP_OBJ => self.fmt_obj_ptr(ptr, depth, out),
                HEAP_ENUM => self.fmt_enum_ptr(ptr, depth, out),
                _ => out.push_str("<fn>"),
            }
            return;
        }
        if let Some((kind, aux)) = array_kind_of(bits as usize) {
            let _ = (kind, aux);
            self.fmt_array_ptr(bits as *mut u8, depth, out);
            return;
        }
        if enum_inst_of(bits as usize).is_some() {
            self.fmt_enum_ptr(bits as *mut u8, depth, out);
            return;
        }
        let idx = unsafe { rnx_obj_class(bits as *const u8) };
        if idx == 0 {
            self.str_tok(&String::from_utf8_lossy(str_bytes(bits as *const u8)), out);
        } else if class_fields_present(idx) {
            self.fmt_obj_ptr(bits as *mut u8, depth, out);
        } else {
            out.push_str("<unknown>");
        }
    }

    fn fmt_elem(&mut self, kind: u64, aux: u64, bits: u64, depth: usize, out: &mut String) {
        match kind {
            KIND_INT => self.num_i64(bits as i64, out),
            KIND_UINT => self.num_u64(bits, out),
            KIND_BOOL => self.boolean(if bits & 1 != 0 { "true" } else { "false" }, out),
            KIND_FLOAT => self.num_float(f64::from_bits(bits), out),
            KIND_STR => {
                if bits == 0 {
                    self.fmt_null(out);
                } else {
                    self.str_tok(&String::from_utf8_lossy(str_bytes(bits as *const u8)), out);
                }
            }
            KIND_ARRAY => {
                if bits == 0 {
                    self.fmt_null(out);
                } else {
                    self.fmt_array_ptr(bits as *mut u8, depth, out);
                }
            }
            KIND_OBJ => {
                if bits == 0 {
                    self.fmt_null(out);
                } else {
                    self.fmt_obj_ptr(bits as *mut u8, depth, out);
                }
            }
            KIND_ENUM => {
                if bits == 0 {
                    self.fmt_null(out);
                } else {
                    self.fmt_enum_noted(bits as *mut u8, aux, depth, out);
                }
            }
            _ => self.fmt_any(bits, depth, out),
        }
    }

    fn fmt_array_ptr(&mut self, ptr: *mut u8, depth: usize, out: &mut String) {
        if depth >= PRETTY_MAX_DEPTH {
            out.push_str("...");
            return;
        }
        let key = ptr as usize;
        if self.stack.contains(&key) {
            out.push_str("<cycle>");
            return;
        }
        let len = arr_len(ptr as *const u8);
        self.stack.push(key);
        out.push('[');
        for i in 0..len {
            if i > 0 {
                out.push_str(", ");
            }
            let bits = unsafe { rnx_array_get(ptr as *const u8, i, 8) };
            self.fmt_elem(KIND_ANY, 0, bits, depth + 1, out);
        }
        out.push(']');
        self.stack.pop();
    }

    fn fmt_obj_ptr(&mut self, ptr: *mut u8, depth: usize, out: &mut String) {
        if depth >= PRETTY_MAX_DEPTH {
            out.push_str("...");
            return;
        }
        let key = ptr as usize;
        if self.stack.contains(&key) {
            out.push_str("<cycle>");
            return;
        }
        let idx = unsafe { rnx_obj_class(ptr as *const u8) };
        if let Some(ns) = namespace_of(idx) {
            self.stack.push(key);
            self.fmt_namespace(&ns.0, &ns.1, depth, out);
            self.stack.pop();
            return;
        }
        let full = type_name_get(idx);
        let name = full.as_deref().map(short_name).unwrap_or("Unknown");
        if name == "Map" {
            self.stack.push(key);
            self.fmt_gmap(ptr, depth, out);
            self.stack.pop();
            return;
        }
        if name == "Set" {
            self.stack.push(key);
            self.fmt_set(ptr, depth, out);
            self.stack.pop();
            return;
        }
        let fields = class_fields_of(idx);
        match fields {
            None => {
                out.push_str(name);
                out.push_str("{...}");
            }
            Some(fields) => {
                self.stack.push(key);
                out.push_str(name);
                out.push('{');
                for (i, (fname, fkind)) in fields.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    let slot = read_word(ptr as *const u8, 16 + i * 8);
                    self.key(|_w, o| o.push_str(fname), out);
                    out.push_str(": ");
                    self.fmt_field(fkind, slot, depth + 1, out);
                }
                out.push('}');
                self.stack.pop();
            }
        }
    }

    fn fmt_namespace(&mut self, alias: &str, exports: &[(String, String)], depth: usize, out: &mut String) {
        if depth >= PRETTY_MAX_DEPTH {
            out.push_str("...");
            return;
        }
        out.push_str("[Module ");
        out.push_str(alias);
        if exports.is_empty() {
            out.push_str("] {}");
            return;
        }
        out.push_str("] { ");
        for (i, (name, kind)) in exports.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            self.key(|_w, o| o.push_str(name), out);
            out.push_str(": ");
            if kind == "fn" {
                out.push_str("[Function: ");
                out.push_str(name);
                out.push_str("]");
            } else if kind == "class" {
                out.push_str("[Class: ");
                out.push_str(name);
                out.push_str("]");
            } else if kind == "enum" {
                out.push_str("[Enum: ");
                out.push_str(name);
                out.push_str("]");
            } else if kind == "null" {
                self.fmt_null(out);
            } else if let Some(v) = kind.strip_prefix("int=") {
                self.num_i64(v.parse::<i64>().unwrap_or(0), out);
            } else if let Some(v) = kind.strip_prefix("bool=") {
                self.boolean(if v == "true" { "true" } else { "false" }, out);
            } else if let Some(v) = kind.strip_prefix("float=") {
                let bits = v.parse::<u64>().unwrap_or(0);
                self.num_float(f64::from_bits(bits), out);
            } else if let Some(v) = kind.strip_prefix("str=") {
                if v.contains('\\') {
                    self.str_tok(&unescape(v), out);
                } else {
                    self.str_tok(v, out);
                }
            } else {
                out.push_str("<unknown>");
            }
        }
        out.push_str(" }");
    }

    fn fmt_field(&mut self, fkind: &str, slot: u64, depth: usize, out: &mut String) {
        let (kind, aux) = field_kind(fkind);
        self.fmt_elem(kind, aux, slot, depth, out);
    }

    fn fmt_gmap(&mut self, ptr: *mut u8, depth: usize, out: &mut String) {
        let inner =
            class_fields_position(unsafe { rnx_obj_class(ptr as *const u8) }, "handle").map(|i| read_word(ptr as *const u8, 16 + i * 8));
        let handle = match inner {
            Some(h) if h != 0 => h as *mut u8,
            _ => {
                out.push_str("{}");
                return;
            }
        };
        let live = gmap_live_ptr(handle);
        if live.is_null() {
            out.push_str("{}");
            return;
        }
        let pairs = gmap_state(live).snapshot();
        out.push('{');
        for (i, (k, v)) in pairs.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            self.key(|w, o| w.fmt_any(*k, depth + 1, o), out);
            out.push_str(": ");
            self.fmt_any(*v, depth + 1, out);
            unsafe {
                rnx_any_release(*k);
                rnx_any_release(*v);
            }
        }
        out.push('}');
    }

    fn fmt_set(&mut self, ptr: *mut u8, depth: usize, out: &mut String) {
        let inner =
            class_fields_position(unsafe { rnx_obj_class(ptr as *const u8) }, "inner").map(|i| read_word(ptr as *const u8, 16 + i * 8));
        let map_ptr = match inner {
            Some(p) if p != 0 => p as *mut u8,
            _ => {
                out.push_str("Set{...}");
                return;
            }
        };
        let midx = unsafe { rnx_obj_class(map_ptr as *const u8) };
        let handle = class_fields_position(midx, "handle").map(|i| read_word(map_ptr as *const u8, 16 + i * 8));
        let handle = match handle {
            Some(h) if h != 0 => h as *mut u8,
            _ => {
                out.push_str("Set{...}");
                return;
            }
        };
        let live = gmap_live_ptr(handle);
        if live.is_null() {
            out.push_str("Set{...}");
            return;
        }
        let pairs = gmap_state(live).snapshot();
        out.push('[');
        for (i, (k, v)) in pairs.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            self.fmt_any(*k, depth + 1, out);
            unsafe {
                rnx_any_release(*k);
                rnx_any_release(*v);
            }
        }
        out.push(']');
    }

    fn fmt_enum_noted(&mut self, ptr: *mut u8, enu_hint: u64, depth: usize, out: &mut String) {
        if depth >= PRETTY_MAX_DEPTH {
            out.push_str("...");
            return;
        }
        let key = ptr as usize;
        if self.stack.contains(&key) {
            out.push_str("<cycle>");
            return;
        }
        let variant = read_word(ptr as *const u8, 16);
        let enu = enum_inst_of(key).map(|(e, _)| e).unwrap_or(enu_hint);
        self.stack.push(key);
        self.fmt_enum_parts(ptr, enu, variant, depth, out);
        self.stack.pop();
    }

    fn fmt_enum_ptr(&mut self, ptr: *mut u8, depth: usize, out: &mut String) {
        if depth >= PRETTY_MAX_DEPTH {
            out.push_str("...");
            return;
        }
        let key = ptr as usize;
        if self.stack.contains(&key) {
            out.push_str("<cycle>");
            return;
        }
        let variant = read_word(ptr as *const u8, 16);
        let enu = enum_inst_of(key).map(|(e, _)| e).unwrap_or(u64::MAX);
        self.stack.push(key);
        self.fmt_enum_parts(ptr, enu, variant, depth, out);
        self.stack.pop();
    }

    fn fmt_enum_parts(&mut self, ptr: *mut u8, enu: u64, variant: u64, depth: usize, out: &mut String) {
        match enum_schema_of(enu, variant) {
            None => {
                out.push_str("Unknown");
            }
            Some(schema) => {
                out.push_str(short_name(&schema.0));
                if !schema.1.is_empty() {
                    out.push('(');
                    for (i, k) in schema.1.iter().enumerate() {
                        if i > 0 {
                            out.push_str(", ");
                        }
                        let slot = read_word(ptr as *const u8, 24 + i * 8);
                        let (kind, aux) = field_kind(k);
                        self.fmt_elem(kind, aux, slot, depth + 1, out);
                    }
                    out.push(')');
                }
            }
        }
    }
}

fn field_kind(desc: &str) -> (u64, u64) {
    let desc = desc.trim();
    if let Some(rest) = desc.strip_prefix("enum:") {
        return (KIND_ENUM, rest.trim().parse::<u64>().unwrap_or(u64::MAX));
    }
    match desc {
        "int" => (KIND_INT, 0),
        "bool" => (KIND_BOOL, 0),
        "float" => (KIND_FLOAT, 0),
        "str" => (KIND_STR, 0),
        "array" => (KIND_ARRAY, 0),
        "obj" => (KIND_OBJ, 0),
        "any" => (KIND_ANY, 0),
        _ => (KIND_ANY, 0),
    }
}

pub fn pretty_any_plain(bits: u64) -> String {
    let mut w = Walker { color: false, stack: Vec::new() };
    let mut out = String::new();
    w.fmt_any(bits, 0, &mut out);
    out
}

pub fn pretty_any_colored(bits: u64, _fd: i64) -> String {
    let mut w = Walker { color: false, stack: Vec::new() };
    let mut out = String::new();
    w.fmt_any(bits, 0, &mut out);
    out
}

pub fn pretty_scalar_tagged(bits: u64, tag: u32) -> String {
    match tag {
        TAG_INT => (bits as i64).to_string(),
        TAG_BOOL => (if bits != 0 { "true" } else { "false" }).to_string(),
        TAG_FLOAT => fmt_float(f64::from_bits(bits)),
        TAG_STR => {
            if bits == 0 {
                "null".to_string()
            } else {
                String::from_utf8_lossy(str_bytes(bits as *const u8)).into_owned()
            }
        }
        _ => pretty_any_plain(bits),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_io_pretty(any: u64, fd: i64) -> *mut u8 {
    alloc_str(&pretty_any_colored(any, fd))
}

fn escape_note(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '|' => out.push_str("\\p"),
            ';' => out.push_str("\\s"),
            ':' => out.push_str("\\c"),
            ',' => out.push_str("\\m"),
            '=' => out.push_str("\\e"),
            _ => out.push(c),
        }
    }
    out
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_pretty_color_on(_fd: i64) -> i64 { 0 }

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_note_fields_desc(idx: u64) -> *mut u8 {
    let Some(fields) = class_fields_of(idx) else {
        return core::ptr::null_mut();
    };
    let mut out = String::new();
    for (i, (name, kind)) in fields.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(name);
        out.push(':');
        out.push_str(kind);
    }
    alloc_str(&out)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_note_enum_desc(enu: u64, variant: u64) -> *mut u8 {
    let Some(schema) = enum_schema_of(enu, variant) else {
        return core::ptr::null_mut();
    };
    let mut out = String::new();
    out.push_str(&schema.0);
    if !schema.1.is_empty() {
        out.push(':');
        for (i, kind) in schema.1.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(kind);
        }
    }
    alloc_str(&out)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_note_namespace_desc(idx: u64) -> *mut u8 {
    let Some(ns) = namespace_of(idx) else {
        return core::ptr::null_mut();
    };
    let mut out = escape_note(&ns.0);
    out.push('|');
    for (i, (name, kind)) in ns.1.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&escape_note(name));
        out.push(':');
        out.push_str(kind);
    }
    alloc_str(&out)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_heap_kind(any: u64) -> i64 {
    heap_kind_of(any).map(|kind| kind as i64).unwrap_or(-1)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_any_box_addr(any: u64) -> i64 {
    any_box_addr(any).map(|addr| addr as i64).unwrap_or(0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_gmap_snapshot(handle: *mut u8) -> *mut u8 {
    let live = gmap_live_ptr(handle);
    if live.is_null() {
        return core::ptr::null_mut();
    }
    let pairs = gmap_state(live).snapshot();
    let out = unsafe { rnx_array_new(pairs.len() * 2, 8) };
    if out.is_null() {
        for (key, val) in &pairs {
            unsafe {
                rnx_any_release(*key);
                rnx_any_release(*val);
            }
        }
        return core::ptr::null_mut();
    }
    for (key, val) in &pairs {
        unsafe {
            rnx_array_push(out, *key, 8);
            rnx_array_push(out, *val, 8);
        }
    }
    out
}
}

#[allow(unused)]
pub mod io {
use alloc::string::ToString;

use super::super::collections::{
    any_box_addr, rnx_any_unbox, ANY_BOX_BOOL, ANY_BOX_FLOAT, ANY_BOX_INT, ANY_BOX_MASK,
    ANY_BOX_STR, ANY_BOX_UINT,
};
use super::super::common::{
    fmt_float_into, str_bytes, TAG_BOOL, TAG_FLOAT, TAG_INT, TAG_STR, TAG_UINT,
};

fn dec_u64_str(mut v: u64, buf: &mut [u8; 20]) -> &str {
    let mut i = buf.len();
    if v == 0 {
        i -= 1;
        buf[i] = b'0';
    } else {
        while v > 0 {
            i -= 1;
            buf[i] = b'0' + (v % 10) as u8;
            v /= 10;
        }
    }
    unsafe { core::str::from_utf8_unchecked(&buf[i..]) }
}

fn dec_i64_str(v: i64, buf: &mut [u8; 20]) -> &str {
    let neg = v < 0;
    let mut mag = v.unsigned_abs();
    let mut i = buf.len();
    if mag == 0 {
        i -= 1;
        buf[i] = b'0';
    } else {
        while mag > 0 {
            i -= 1;
            buf[i] = b'0' + (mag % 10) as u8;
            mag /= 10;
        }
    }
    if neg {
        i -= 1;
        buf[i] = b'-';
    }
    unsafe { core::str::from_utf8_unchecked(&buf[i..]) }
}

struct SerialFmt;

impl core::fmt::Write for SerialFmt {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        if serial_write(s.as_bytes()) {
            Ok(())
        } else {
            Err(core::fmt::Error)
        }
    }
}

fn print_str_payload(bits: u64) {
    if bits == 0 {
        let _ = serial_write(b"null");
    } else {
        let text = alloc::string::String::from_utf8_lossy(str_bytes(bits as *const u8));
        let _ = serial_write(text.as_bytes());
    }
}

fn boxed_tag(any: u64) -> Option<u32> {
    if any_box_addr(any).is_none() {
        return None;
    }
    match any & ANY_BOX_MASK {
        ANY_BOX_INT => Some(TAG_INT),
        ANY_BOX_BOOL => Some(TAG_BOOL),
        ANY_BOX_FLOAT => Some(TAG_FLOAT),
        ANY_BOX_STR => Some(TAG_STR),
        ANY_BOX_UINT => Some(TAG_UINT),
        _ => None,
    }
}

#[cfg(test)]
static SERIAL_CAPTURE: super::super::collections::SpinMutex<alloc::vec::Vec<u8>> =
    super::super::collections::SpinMutex::new(alloc::vec::Vec::new());

fn serial_write(bytes: &[u8]) -> bool {
    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
    {
        super::bump::serial_puts(bytes);
        return true;
    }
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        unsafe {
            core::ptr::write_volatile(0x0900_0024usize as *mut u8, 1);
            core::ptr::write_volatile(0x0900_0025usize as *mut u8, 3);
            for &b in bytes {
                core::ptr::write_volatile(0x0900_0000usize as *mut u8, b);
            }
        }
        return true;
    }
    #[cfg(test)]
    {
        SERIAL_CAPTURE.lock().extend_from_slice(bytes);
        return true;
    }
    #[allow(unreachable_code)]
    {
        let _ = bytes;
        false
    }
}

pub(crate) fn stdout_write_all_impl(
    ptr: *const u8,
    len: usize,
    write: fn(&[u8]) -> bool,
) -> i64 {
    if ptr.is_null() || len == 0 {
        return 0;
    }
    let bytes = unsafe { core::slice::from_raw_parts(ptr, len) };
    if write(bytes) {
        len as i64
    } else {
        -1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_print_str(ptr: *const u8, len: usize) {
    if ptr.is_null() || len == 0 {
        return;
    }
    let bytes = unsafe { core::slice::from_raw_parts(ptr, len) };
    let text = alloc::string::String::from_utf8_lossy(bytes);
    let _ = serial_write(text.as_bytes());
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_stdout_write_all(ptr: *const u8, len: usize) -> i64 {
    stdout_write_all_impl(ptr, len, serial_write)
}
#[unsafe(no_mangle)]
pub extern "C" fn rnx_print_i64(val: i64) {
    let _ = serial_write(val.to_string().as_bytes());
}
// Freestanding twin of hosted rnx_print_val (native/io.rs) over the
// serial writer. Floats follow the freestanding fmt_float_into rule
// (plain Display), matching the freestanding pretty walker; the hosted
// integral {:.1} rule is deliberately not applied here.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_print_val(bits: u64, tag: u32) {
    let mut buf = [0u8; 20];
    match tag {
        TAG_INT => {
            let text = dec_i64_str(bits as i64, &mut buf);
            let _ = serial_write(text.as_bytes());
        }
        TAG_UINT => {
            let text = dec_u64_str(bits, &mut buf);
            let _ = serial_write(text.as_bytes());
        }
        TAG_BOOL => {
            let _ = serial_write(if bits != 0 { b"true" } else { b"false" });
        }
        TAG_FLOAT => {
            let _ = fmt_float_into(f64::from_bits(bits), &mut SerialFmt);
        }
        TAG_STR => print_str_payload(bits),
        _ => {
            if bits == 0 {
                let _ = serial_write(b"null");
            } else if let Some(inner) = boxed_tag(bits) {
                let payload = unsafe { rnx_any_unbox(bits) };
                match inner {
                    TAG_INT => {
                        let text = dec_i64_str(payload as i64, &mut buf);
                        let _ = serial_write(text.as_bytes());
                    }
                    TAG_UINT => {
                        let text = dec_u64_str(payload, &mut buf);
                        let _ = serial_write(text.as_bytes());
                    }
                    TAG_BOOL => {
                        let _ = serial_write(if payload != 0 { b"true" } else { b"false" });
                    }
                    TAG_STR => print_str_payload(payload),
                    _ => {
                        let _ = fmt_float_into(f64::from_bits(payload), &mut SerialFmt);
                    }
                }
            } else {
                let text = super::pretty::pretty_any_colored(bits, 1);
                let _ = serial_write(text.as_bytes());
            }
        }
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn rnx_io_warn_missing_arg() {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_panic(msg_ptr: *const u8, msg_len: usize) -> ! { loop {} }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_set_panic_handler(_handler: Option<unsafe extern "C" fn(*const u8)>) {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_init(argc: i32, argv: *const *const u8) {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_clock_monotonic_nanos() -> u64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_clock_wall_ms() -> i64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_sleep_nanos(nanos: u64) {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_open(path: *const u8, mode: i64) -> *mut u8 { unsafe { super::fs::ramfs_file_open_impl(path, mode) } }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_close(handle: *mut u8) { unsafe { super::fs::ramfs_file_close_impl(handle) } }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_io_read_line() -> *mut u8 { core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_read_bytes(fhandle: *mut u8, buf: *mut u8, off: i64, len: i64) -> i64 { unsafe { super::fs::ramfs_file_read_bytes_impl(fhandle, buf, off, len) } }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_write_bytes(fhandle: *mut u8, buf: *mut u8, off: i64, len: i64) -> i64 { unsafe { super::fs::ramfs_file_write_bytes_impl(fhandle, buf, off, len) } }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_read_text(handle: *mut u8) -> *mut u8 { unsafe { super::fs::ramfs_file_read_text_impl(handle) } }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_read_text_err(handle: *mut u8) -> *mut u8 { unsafe { super::fs::ramfs_file_read_text_err_impl(handle) } }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_write_text(handle: *mut u8, text: *const u8) -> i64 { unsafe { super::fs::ramfs_file_write_text_impl(handle, text) } }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_flush(handle: *mut u8) { let _ = handle; }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_seek(handle: *mut u8, pos: i64) -> i64 { super::fs::ramfs_file_seek_impl(handle, pos) }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_tell(handle: *mut u8) -> i64 { super::fs::ramfs_file_tell_impl(handle) }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_lock(handle: *mut u8, blocking: i64) -> i64 { let _ = (handle, blocking); -1 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_unlock(handle: *mut u8) -> i64 { let _ = handle; -1 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_lock_err(handle: *mut u8) -> *mut u8 { let _ = handle; core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_io_is_tty(fd: i64) -> bool { false }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_io_winsize() -> *mut u8 { core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_io_set_raw(fd: i64, enabled: i64) -> *mut u8 { core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_file_from_handle(fd: i64, readable: i64, writable: i64) -> *mut u8 { core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_path_exists(path: *const u8) -> bool { false }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_path_remove(path: *const u8) -> bool { false }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_is_protected_path(path: *const u8) -> bool { let _ = path; false }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rnx_check_protected_write(path: *const u8) { let _ = path; }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_panic_str(s: *const u8) -> ! { loop {} }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_env_args_count() -> i64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_env_args_get(index: i64) -> *mut u8 { core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_env_get(key: *const u8) -> *mut u8 { core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_env_has(key: *const u8) -> bool { false }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_env_set(key: *const u8, val: *const u8) {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_env_cwd() -> *mut u8 { core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_host_version() -> *mut u8 { core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_env_exit(code: i64) -> ! { loop {} }
#[unsafe(no_mangle)]
pub extern "C" fn rnx_set_spawn_allowlist(csv: *const u8, len: usize) {}
#[unsafe(no_mangle)]
pub extern "C" fn rnx_clear_spawn_restriction() {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_pid() -> i64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_remove_env(key: *const u8) {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_all_env_count() -> i64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_all_env_get(index: i64) -> *mut u8 { core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_chdir(path: *const u8) -> i64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_os_platform() -> *mut u8 { core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_os_arch() -> *mut u8 { core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_os_hostname() -> *mut u8 { core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_os_tmpdir() -> *mut u8 { core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_os_homedir() -> *mut u8 { core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_os_cpu_count() -> i64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_os_uptime() -> u64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_spawn(
    cmd: *const u8,
    args: *const u8,
    cwd: *const u8,
    env: *const u8,
    si: i64,
    so: i64,
    se: i64,
) -> i64 { -1 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_run(
    cmd: *const u8,
    args: *const u8,
    cwd: *const u8,
    env: *const u8,
    si: i64,
    so: i64,
    se: i64,
) -> i64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_pid_of(handle: i64) -> i64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_write_stdin(handle: i64, buf: *mut u8, off: i64, len: i64) -> i64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_read_stdout(handle: i64, buf: *mut u8, off: i64, len: i64) -> i64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_read_stderr(handle: i64, buf: *mut u8, off: i64, len: i64) -> i64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_close_stdin(handle: i64) {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_wait(handle: i64) -> i64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_try_wait(handle: i64) -> i64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_kill(handle: i64, sig: i64) -> i64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_take_stdout(handle: i64) -> i64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_take_stderr(handle: i64) -> i64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_exit_code(handle: i64) -> i64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_process_forget(handle: i64) {}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    fn failing_write(_bytes: &[u8]) -> bool {
        false
    }

    fn capture_take() -> Vec<u8> {
        core::mem::take(&mut *SERIAL_CAPTURE.lock())
    }

    #[test]
    fn stdout_write_all_null_zero_and_failure_arms() {
        let byte = [b'x'];
        assert_eq!(stdout_write_all_impl(core::ptr::null(), 5, failing_write), 0);
        assert_eq!(stdout_write_all_impl(core::ptr::null(), 0, failing_write), 0);
        assert_eq!(stdout_write_all_impl(byte.as_ptr(), 0, failing_write), 0);
        let payload = b"hello\0world\n";
        assert_eq!(stdout_write_all_impl(payload.as_ptr(), payload.len(), failing_write), -1);
    }

    #[test]
    fn stdout_write_all_and_print_serial_capture() {
        let _ = capture_take();
        unsafe {
            assert_eq!(__rnx_stdout_write_all(core::ptr::null(), 5), 0);
            assert_eq!(__rnx_stdout_write_all(core::ptr::null(), 0), 0);
            let byte = [b'x'];
            assert_eq!(__rnx_stdout_write_all(byte.as_ptr(), 0), 0);
        }
        assert!(capture_take().is_empty());

        let payload = b"hello\0world\n";
        assert_eq!(unsafe { __rnx_stdout_write_all(payload.as_ptr(), payload.len()) }, 12);
        assert_eq!(capture_take(), payload);

        let pat = b"0123456789abcdef";
        let mut big = Vec::with_capacity(100_000);
        while big.len() < 100_000 {
            big.extend_from_slice(pat);
        }
        big.truncate(100_000);
        assert_eq!(
            unsafe { __rnx_stdout_write_all(big.as_ptr(), big.len()) },
            100_000
        );
        assert_eq!(capture_take(), big);

        unsafe {
            rnx_print_str(core::ptr::null(), 5);
            let byte = [b'x'];
            rnx_print_str(byte.as_ptr(), 0);
        }
        unsafe { rnx_print_str(b"a\xffb\n".as_ptr(), 4) };
        assert_eq!(capture_take(), Vec::from(b"a\xef\xbf\xbdb\n".as_slice()));

        unsafe { rnx_print_str(b"plain".as_ptr(), 5) };
        assert_eq!(capture_take(), b"plain".to_vec());

        for (val, text) in [
            (0i64, b"0".to_vec()),
            (-1, b"-1".to_vec()),
            (42, b"42".to_vec()),
            (i64::MAX, b"9223372036854775807".to_vec()),
            (i64::MIN, b"-9223372036854775808".to_vec()),
        ] {
            rnx_print_i64(val);
            assert_eq!(capture_take(), text);
        }
    }

    #[test]
    fn print_val_fs_serial_capture_matrix() {
        use crate::collections::{
            rnx_any_box, rnx_array_new, rnx_array_push, rnx_heap_track, HEAP_OBJ,
        };
        use crate::common::{alloc_str, rnx_alloc, str_alloc, STR_HEADER};
        use alloc::format;

        let pv = |bits: u64, tag: u32| -> Vec<u8> {
            unsafe { rnx_print_val(bits, tag) };
            capture_take()
        };
        let _ = capture_take();

        for (v, text) in [
            (0i64, b"0".to_vec()),
            (-1, b"-1".to_vec()),
            (42, b"42".to_vec()),
            (i64::MAX, b"9223372036854775807".to_vec()),
            (i64::MIN, b"-9223372036854775808".to_vec()),
            (i64::MIN + 1, b"-9223372036854775807".to_vec()),
        ] {
            assert_eq!(pv(v as u64, crate::common::TAG_INT), text, "int {v}");
        }
        for (v, text) in [
            (0u64, b"0".to_vec()),
            (7, b"7".to_vec()),
            (u64::MAX, b"18446744073709551615".to_vec()),
            (u64::MAX - 1, b"18446744073709551614".to_vec()),
        ] {
            assert_eq!(pv(v, crate::common::TAG_UINT), text, "uint {v}");
        }
        for (v, text) in [(0u64, b"false".to_vec()), (1, b"true".to_vec()), (2, b"true".to_vec())] {
            assert_eq!(pv(v, crate::common::TAG_BOOL), text, "bool {v}");
        }

        let fb = |v: f64| v.to_bits();
        for (bits, text) in [
            (fb(0.0), b"0".to_vec()),
            (fb(-0.0), b"-0".to_vec()),
            (fb(1.0), b"1".to_vec()),
            (fb(100.0), b"100".to_vec()),
            (fb(1.5), b"1.5".to_vec()),
            (fb(-2.25), b"-2.25".to_vec()),
            (fb(1e20), b"100000000000000000000".to_vec()),
            (0x44b52d02c7e14af6u64, b"100000000000000000000000".to_vec()),
            (0x3ff0000000000001u64, b"1.0000000000000002".to_vec()),
            (fb(f64::INFINITY), b"inf".to_vec()),
            (fb(f64::NEG_INFINITY), b"-inf".to_vec()),
            (fb(f64::NAN), b"NaN".to_vec()),
            (0xfff8000000000000u64, b"NaN".to_vec()),
            (0x7ff0000000000001u64, b"NaN".to_vec()),
            (0xfff0123456789abcu64, b"NaN".to_vec()),
        ] {
            assert_eq!(pv(bits, crate::common::TAG_FLOAT), text, "float {bits:#x}");
        }
        assert_eq!(
            pv(fb(1e308), crate::common::TAG_FLOAT),
            format!("1{}", "0".repeat(308)).into_bytes()
        );
        let sub = pv(fb(5e-324), crate::common::TAG_FLOAT);
        assert_eq!(sub.len(), 326);
        assert_eq!(&sub[..5], b"0.000");
        assert_eq!(*sub.last().unwrap(), b'5');
        assert!(!sub.contains(&b'e') && !sub.contains(&b'E'));

        let tag_str = crate::common::TAG_STR;
        let tag_ptr = crate::common::TAG_PTR;
        assert_eq!(pv(alloc_str("hi there") as u64, tag_str), b"hi there".to_vec());
        assert!(pv(alloc_str("") as u64, tag_str).is_empty());
        assert_eq!(pv(0, tag_str), b"null".to_vec());
        let raw = str_alloc(4);
        assert!(!raw.is_null());
        unsafe {
            core::ptr::copy_nonoverlapping([b'a', 0xff, 0xfe, b'b'].as_ptr(), raw.add(STR_HEADER), 4);
        }
        assert_eq!(pv(raw as u64, tag_str), b"a\xef\xbf\xbd\xef\xbf\xbdb".to_vec());

        assert_eq!(pv(0, tag_ptr), b"null".to_vec());
        assert_eq!(pv(0, 999), b"null".to_vec());

        let tag_int = crate::common::TAG_INT;
        let tag_uint = crate::common::TAG_UINT;
        let tag_bool = crate::common::TAG_BOOL;
        let tag_float = crate::common::TAG_FLOAT;
        assert_eq!(pv(unsafe { rnx_any_box(tag_int, i64::MIN as u64) }, tag_ptr), b"-9223372036854775808".to_vec());
        assert_eq!(pv(unsafe { rnx_any_box(tag_int, 42) }, tag_ptr), b"42".to_vec());
        assert_eq!(pv(unsafe { rnx_any_box(tag_uint, u64::MAX) }, tag_ptr), b"18446744073709551615".to_vec());
        assert_eq!(pv(unsafe { rnx_any_box(tag_bool, 1) }, tag_ptr), b"true".to_vec());
        assert_eq!(pv(unsafe { rnx_any_box(tag_bool, 0) }, tag_ptr), b"false".to_vec());
        assert_eq!(pv(unsafe { rnx_any_box(tag_float, fb(2.0)) }, tag_ptr), b"2".to_vec());
        assert_eq!(pv(unsafe { rnx_any_box(tag_float, fb(1.5)) }, tag_ptr), b"1.5".to_vec());
        assert_eq!(pv(unsafe { rnx_any_box(tag_float, 0xfff0123456789abc) }, tag_ptr), b"NaN".to_vec());
        assert_eq!(pv(unsafe { rnx_any_box(tag_str, alloc_str("boxed") as u64) }, tag_ptr), b"boxed".to_vec());
        assert_eq!(pv(unsafe { rnx_any_box(tag_str, 0) }, tag_ptr), b"null".to_vec());

        let arr = unsafe { rnx_array_new(4, 8) };
        assert!(!arr.is_null());
        unsafe {
            rnx_array_push(arr, rnx_any_box(tag_int, 42), 8);
            rnx_array_push(arr, rnx_any_box(tag_float, fb(2.5)), 8);
            rnx_array_push(arr, rnx_any_box(tag_bool, 1), 8);
            rnx_array_push(arr, rnx_any_box(tag_float, fb(3.0)), 8);
        }
        unsafe { crate::pretty::rnx_note_array_kind(arr, 6, 0) };
        assert_eq!(pv(arr as u64, tag_ptr), b"[42, 2.5, true, 3]".to_vec());
        let empty = unsafe { rnx_array_new(0, 8) };
        assert!(!empty.is_null());
        unsafe { crate::pretty::rnx_note_array_kind(empty, 6, 0) };
        assert_eq!(pv(empty as u64, tag_ptr), b"[]".to_vec());

        unsafe { crate::pretty::rnx_note_fields(77, alloc_str("x:int,y:float")) };
        let obj = unsafe { rnx_alloc(64, 8) };
        assert!(!obj.is_null());
        unsafe {
            (obj.add(8) as *mut u64).write_unaligned(77);
            (obj.add(16) as *mut u64).write_unaligned(42);
            (obj.add(24) as *mut u64).write_unaligned(fb(3.0));
            rnx_heap_track(obj, HEAP_OBJ, 0, 0);
        }
        assert_eq!(pv(obj as u64, tag_ptr), b"Unknown{x: 42, y: 3}".to_vec());
    }
}
}

#[allow(unused)]
pub mod fs {
use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::super::collections::{
    bytes_len_impl, bytes_state, rnx_array_new, rnx_array_push, ByteBufferState, SpinMutex,
};
use super::super::common::{alloc_str, native_str, str_bytes};

// Ramfs core storage (10dg, internal only; exported entries wired in 10dh+).
// D1 hybrid: per-file Vec<u8> via the global allocator under a hard accounted
// byte cap. 256 KiB matches the bump arena, so accounted bytes cannot exceed
// what the arena can hold without an embedder hook allocator.
pub(crate) const RAMFS_CAP_BYTES: usize = 256 * 1024;
// D7: hosted paths run to ~4096; freestanding storage stays small.
pub(crate) const RAMFS_PATH_MAX: usize = 512;
// Bounds map/key metadata overhead that data accounting does not see.
pub(crate) const RAMFS_MAX_NODES: usize = 1024;
pub(crate) const RAMFS_FILE_MODE: u32 = 0o644;
pub(crate) const RAMFS_DIR_MODE: u32 = 0o755;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RamfsKind {
    File,
    Dir,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RamfsInode {
    pub(crate) kind: RamfsKind,
    pub(crate) mode: u32,
    pub(crate) data: Vec<u8>,
}

impl RamfsInode {
    pub(crate) fn file(data: Vec<u8>) -> RamfsInode {
        RamfsInode { kind: RamfsKind::File, mode: RAMFS_FILE_MODE, data }
    }

    pub(crate) fn dir() -> RamfsInode {
        RamfsInode { kind: RamfsKind::Dir, mode: RAMFS_DIR_MODE, data: Vec::new() }
    }
}

pub(crate) struct RamfsNode {
    pub(crate) kind: RamfsKind,
    pub(crate) mode: u32,
    pub(crate) data: Arc<SpinMutex<Vec<u8>>>,
}

impl RamfsNode {
    fn file(data: Vec<u8>) -> RamfsNode {
        RamfsNode {
            kind: RamfsKind::File,
            mode: RAMFS_FILE_MODE,
            data: Arc::new(SpinMutex::new(data)),
        }
    }

    fn dir() -> RamfsNode {
        RamfsNode {
            kind: RamfsKind::Dir,
            mode: RAMFS_DIR_MODE,
            data: Arc::new(SpinMutex::new(Vec::new())),
        }
    }

    fn snapshot(&self) -> RamfsInode {
        RamfsInode {
            kind: self.kind,
            mode: self.mode,
            data: self.data.with(|data| data.clone()),
        }
    }

    fn charge(&self, key: &str) -> usize {
        key.len() + self.data.with(|data| data.len())
    }

    fn len(&self) -> usize {
        self.data.with(|data| data.len())
    }
}

pub(crate) struct RamfsStore {
    pub(crate) map: BTreeMap<String, RamfsNode>,
    pub(crate) bytes_used: usize,
    detached_bytes: usize,
}

impl RamfsStore {
    pub(crate) const fn new() -> RamfsStore {
        RamfsStore { map: BTreeMap::new(), bytes_used: 0, detached_bytes: 0 }
    }

    fn ensure_root(&mut self) {
        if !self.map.contains_key("/") {
            self.map.insert(String::from("/"), RamfsNode::dir());
            self.bytes_used += 1;
        }
    }

    fn total_used(&self) -> usize {
        self.bytes_used + self.detached_bytes
    }
}

static RAMFS: SpinMutex<RamfsStore> = SpinMutex::new(RamfsStore::new());

// All-or-nothing capacity predicate (D1/D2): true only when replacing
// replaced_charge accounted bytes with new_charge stays within the cap.
pub(crate) fn ramfs_can_store(used: usize, replaced_charge: usize, new_charge: usize) -> bool {
    used.checked_sub(replaced_charge)
        .and_then(|base| base.checked_add(new_charge))
        .is_some_and(|total| total <= RAMFS_CAP_BYTES)
}

pub(crate) fn ramfs_node_fits(count: usize) -> bool {
    count < RAMFS_MAX_NODES
}

fn ramfs_push_segment<'a>(parts: &mut Vec<&'a str>, segment: &'a str) {
    match segment {
        "" | "." => {}
        ".." => {
            parts.pop();
        }
        _ => parts.push(segment),
    }
}

// Lexical normalization only: no symlink chasing (D3 is a later decision).
// "" resolves to cwd here; whether fallible ops accept "" is the caller's
// choice in 10di, so this helper must not be read as that permission.
pub(crate) fn ramfs_normalize<'a>(path: &'a str, cwd: &'a str) -> Option<String> {
    if path.len() > RAMFS_PATH_MAX || cwd.len() > RAMFS_PATH_MAX {
        return None;
    }
    let mut parts: Vec<&'a str> = Vec::new();
    if !path.starts_with('/') {
        for segment in cwd.split('/') {
            ramfs_push_segment(&mut parts, segment);
        }
    }
    for segment in path.split('/') {
        ramfs_push_segment(&mut parts, segment);
    }
    let mut out = String::new();
    if parts.is_empty() {
        out.push('/');
    } else {
        for part in &parts {
            out.push('/');
            out.push_str(part);
        }
    }
    if out.len() > RAMFS_PATH_MAX {
        None
    } else {
        Some(out)
    }
}

pub(crate) fn ramfs_normalize_absolute(path: &str) -> Option<String> {
    if path.is_empty() || !path.starts_with('/') {
        return None;
    }
    ramfs_normalize(path, "/")
}

fn ramfs_key_is_normalized(key: &str) -> bool {
    ramfs_normalize_absolute(key).as_deref() == Some(key)
}

#[cfg(test)]
pub(crate) fn ramfs_reset_for_test() {
    RAMFS_HANDLES.with_mut(|handles| handles.clear());
    RAMFS_LAST_FS_ERR.with_mut(|last| *last = None);
    RAMFS.with_mut(|store| {
        *store = RamfsStore::new();
        store.ensure_root();
    });
}

pub(crate) fn ramfs_used_bytes() -> usize {
    RAMFS.with(|store| store.bytes_used)
}

pub(crate) fn ramfs_node_count() -> usize {
    RAMFS.with(|store| store.map.len())
}

pub(crate) fn ramfs_get(key: &str) -> Option<RamfsInode> {
    if !ramfs_key_is_normalized(key) {
        return None;
    }
    RAMFS.with_mut(|store| {
        store.ensure_root();
        store.map.get(key).map(|node| node.snapshot())
    })
}

// Replacing a file's Vec allocates a fresh one; on the bump allocator the
// old bytes are not reclaimed (accounting still charges only the new data).
pub(crate) fn ramfs_put_file(key: &str, data: &[u8]) -> bool {
    if !ramfs_key_is_normalized(key) {
        return false;
    }
    let data = data.to_vec();
    RAMFS.with_mut(|store| {
        store.ensure_root();
        match store.map.get(key) {
            Some(node) if node.kind == RamfsKind::Dir => false,
            Some(node) => {
                let old_charge = node.charge(key);
                let new_charge = key.len() + data.len();
                if !ramfs_can_store(store.total_used(), old_charge, new_charge) {
                    return false;
                }
                let base = store.bytes_used - old_charge;
                store.bytes_used = base + new_charge;
                *node.data.lock() = data;
                true
            }
            None => {
                if !ramfs_node_fits(store.map.len()) {
                    return false;
                }
                let new_charge = key.len() + data.len();
                if !ramfs_can_store(store.total_used(), 0, new_charge) {
                    return false;
                }
                store.bytes_used += new_charge;
                store.map.insert(key.to_string(), RamfsNode::file(data));
                true
            }
        }
    })
}

pub(crate) fn ramfs_put_dir(key: &str) -> bool {
    if !ramfs_key_is_normalized(key) {
        return false;
    }
    RAMFS.with_mut(|store| {
        store.ensure_root();
        match store.map.get(key) {
            Some(node) => node.kind == RamfsKind::Dir,
            None => {
                if !ramfs_node_fits(store.map.len()) {
                    return false;
                }
                if !ramfs_can_store(store.total_used(), 0, key.len()) {
                    return false;
                }
                store.bytes_used += key.len();
                store.map.insert(key.to_string(), RamfsNode::dir());
                true
            }
        }
    })
}

pub(crate) fn ramfs_remove(key: &str) -> Option<RamfsInode> {
    if key == "/" || !ramfs_key_is_normalized(key) {
        return None;
    }
    RAMFS.with_mut(|store| {
        store.ensure_root();
        let node = store.map.remove(key)?;
        let charge = node.charge(key);
        let snapshot = node.snapshot();
        store.bytes_used = store.bytes_used.saturating_sub(charge);
        if Arc::strong_count(&node.data) > 1 {
            store.detached_bytes += charge;
        }
        Some(snapshot)
    })
}

pub(crate) const RAMFS_ERR_ENOENT: &str = "No such file or directory (os error 2)";
pub(crate) const RAMFS_ERR_EEXIST: &str = "File exists (os error 17)";
pub(crate) const RAMFS_ERR_ENOTDIR: &str = "Not a directory (os error 20)";
pub(crate) const RAMFS_ERR_EISDIR: &str = "Is a directory (os error 21)";
pub(crate) const RAMFS_ERR_ENOSPC: &str = "No space left on device (os error 28)";
pub(crate) const RAMFS_ERR_ENAMETOOLONG: &str = "File name too long (os error 36)";
pub(crate) const RAMFS_ERR_ENOTEMPTY: &str = "Directory not empty (os error 39)";
pub(crate) const RAMFS_ERR_EINVAL: &str = "Invalid argument (os error 22)";
pub(crate) const RAMFS_ERR_EBUSY: &str = "Device or resource busy (os error 16)";

pub(crate) fn ramfs_error_text(verb: &str, path: &str, reason: &str) -> String {
    alloc::format!("{verb} failed for `{path}`: {reason}")
}

fn ramfs_resolve(raw: &str) -> Result<String, &'static str> {
    if raw.is_empty() {
        return Err(RAMFS_ERR_ENOENT);
    }
    ramfs_normalize(raw, "/").ok_or(RAMFS_ERR_ENAMETOOLONG)
}

fn ramfs_parent_reason(store: &RamfsStore, key: &str) -> Option<&'static str> {
    if ramfs_ancestor_is_file(store, key) {
        return Some(RAMFS_ERR_ENOTDIR);
    }
    let parent = match key.rsplit_once('/') {
        Some(("", _)) | None => "/",
        Some((head, _)) => head,
    };
    match store.map.get(parent) {
        Some(node) if node.kind == RamfsKind::Dir => None,
        Some(_) => Some(RAMFS_ERR_ENOTDIR),
        None => Some(RAMFS_ERR_ENOENT),
    }
}

fn ramfs_ancestor_is_file(store: &RamfsStore, key: &str) -> bool {
    let mut idx = 0usize;
    while let Some(pos) = key[idx + 1..].find('/') {
        let end = idx + 1 + pos;
        if let Some(node) = store.map.get(&key[..end]) {
            if node.kind != RamfsKind::Dir {
                return true;
            }
        }
        idx = end;
    }
    false
}

fn ramfs_lookup_reason(store: &RamfsStore, key: &str) -> &'static str {
    if ramfs_ancestor_is_file(store, key) {
        RAMFS_ERR_ENOTDIR
    } else {
        RAMFS_ERR_ENOENT
    }
}

fn ramfs_has_children(store: &RamfsStore, key: &str) -> bool {
    let prefix = if key == "/" {
        String::from("/")
    } else {
        alloc::format!("{key}/")
    };
    store.map.keys().any(|k| k != key && k.starts_with(&prefix))
}

fn ramfs_subtree_keys(store: &RamfsStore, key: &str) -> Vec<String> {
    if key == "/" {
        return alloc::vec![String::from("/")];
    }
    let prefix = alloc::format!("{key}/");
    store
        .map
        .keys()
        .filter(|k| k.as_str() == key || k.starts_with(&prefix))
        .cloned()
        .collect()
}

fn ramfs_remove_entry_locked(store: &mut RamfsStore, key: &str) -> bool {
    let Some(node) = store.map.remove(key) else {
        return false;
    };
    let charge = node.charge(key);
    store.bytes_used = store.bytes_used.saturating_sub(charge);
    if Arc::strong_count(&node.data) > 1 {
        store.detached_bytes += charge;
    }
    true
}

pub(crate) fn ramfs_error_text_two(verb: &str, from: &str, to: &str, reason: &str) -> String {
    alloc::format!("{verb} failed from `{from}` to `{to}`: {reason}")
}

pub(crate) struct RamfsHandle {
    data: Arc<SpinMutex<Vec<u8>>>,
    path: String,
    cursor: i64,
    readable: bool,
    writable: bool,
    append: bool,
}

static RAMFS_HANDLES: SpinMutex<BTreeSet<usize>> = SpinMutex::new(BTreeSet::new());

fn ramfs_handle_live(handle: *mut u8) -> bool {
    !handle.is_null() && RAMFS_HANDLES.with(|set| set.contains(&(handle as usize)))
}

fn ramfs_handle_ref(handle: *mut u8) -> Option<&'static mut RamfsHandle> {
    if !ramfs_handle_live(handle) {
        return None;
    }
    Some(unsafe { &mut *(handle as *mut RamfsHandle) })
}

struct RamfsHandleSnap {
    data: Arc<SpinMutex<Vec<u8>>>,
    path: String,
    cursor: i64,
    readable: bool,
    writable: bool,
    append: bool,
}

fn ramfs_handle_snap(handle: *mut u8) -> Option<RamfsHandleSnap> {
    let h = ramfs_handle_ref(handle)?;
    Some(RamfsHandleSnap {
        data: h.data.clone(),
        path: h.path.clone(),
        cursor: h.cursor,
        readable: h.readable,
        writable: h.writable,
        append: h.append,
    })
}

fn ramfs_handle_set_cursor(handle: *mut u8, cursor: i64) {
    if let Some(h) = ramfs_handle_ref(handle) {
        h.cursor = cursor;
    }
}

pub(crate) unsafe fn ramfs_file_open_impl(path: *const u8, mode: i64) -> *mut u8 {
    let raw = native_str(path);
    let (readable, writable, append, create, truncate, create_new) = match mode {
        1 => (false, true, false, true, true, false),
        2 => (false, true, true, true, false, false),
        3 => (true, true, false, false, false, false),
        4 => (false, true, false, true, false, true),
        5 => (false, true, false, true, false, false),
        _ => (true, false, false, false, false, false),
    };
    let key = match ramfs_resolve(&raw) {
        Ok(key) => key,
        Err(_) => return core::ptr::null_mut(),
    };
    let data = {
        let mut store = RAMFS.lock();
        store.ensure_root();
        match store.map.get(&key) {
            Some(node) if node.kind == RamfsKind::Dir => return core::ptr::null_mut(),
            Some(node) => {
                if create_new {
                    return core::ptr::null_mut();
                }
                let arc = node.data.clone();
                if truncate {
                    let old_len = arc.with(|bytes| bytes.len());
                    if old_len > 0 {
                        store.bytes_used = store.bytes_used.saturating_sub(old_len);
                        arc.with_mut(|bytes| bytes.clear());
                    }
                }
                arc
            }
            None => {
                if !create || ramfs_parent_reason(&store, &key).is_some() {
                    return core::ptr::null_mut();
                }
                if !ramfs_node_fits(store.map.len())
                    || !ramfs_can_store(store.total_used(), 0, key.len())
                {
                    return core::ptr::null_mut();
                }
                store.bytes_used += key.len();
                let node = RamfsNode::file(Vec::new());
                let arc = node.data.clone();
                store.map.insert(key.clone(), node);
                arc
            }
        }
    };
    let boxed = Box::into_raw(Box::new(RamfsHandle {
        data,
        path: key,
        cursor: 0,
        readable,
        writable,
        append,
    })) as *mut u8;
    RAMFS_HANDLES.with_mut(|set| {
        set.insert(boxed as usize);
    });
    boxed
}

pub(crate) unsafe fn ramfs_file_close_impl(handle: *mut u8) {
    if handle.is_null() {
        return;
    }
    let removed = RAMFS_HANDLES.with_mut(|set| set.remove(&(handle as usize)));
    if !removed {
        return;
    }
    let boxed = unsafe { Box::from_raw(handle as *mut RamfsHandle) };
    {
        let mut store = RAMFS.lock();
        store.ensure_root();
        let attached = store
            .map
            .get(&boxed.path)
            .is_some_and(|node| Arc::ptr_eq(&node.data, &boxed.data));
        if !attached && Arc::strong_count(&boxed.data) == 1 {
            let charge = boxed.path.len() + boxed.data.with(|bytes| bytes.len());
            store.detached_bytes = store.detached_bytes.saturating_sub(charge);
        }
    }
    drop(boxed);
}

fn ramfs_handle_write(handle: *mut u8, bytes: &[u8]) -> i64 {
    let snap = match ramfs_handle_snap(handle) {
        Some(snap) => snap,
        None => return -1,
    };
    if bytes.is_empty() {
        return 0;
    }
    if !snap.writable {
        return -1;
    }
    let mut store = RAMFS.lock();
    store.ensure_root();
    let old_len = snap.data.with(|data| data.len());
    let pos = if snap.append {
        old_len
    } else if snap.cursor > 0 {
        snap.cursor as usize
    } else {
        0
    };
    let end = match pos.checked_add(bytes.len()) {
        Some(end) => end,
        None => return -1,
    };
    let growth = end.saturating_sub(old_len);
    let attached = store
        .map
        .get(&snap.path)
        .is_some_and(|node| Arc::ptr_eq(&node.data, &snap.data));
    if attached {
        let replaced = snap.path.len() + old_len;
        let new_charge = snap.path.len() + old_len.max(end);
        if !ramfs_can_store(store.total_used(), replaced, new_charge) {
            return -1;
        }
    } else if !ramfs_can_store(store.total_used(), 0, growth) {
        return -1;
    }
    {
        let mut data = snap.data.lock();
        if end > data.len() {
            data.resize(end, 0);
        }
        data[pos..end].copy_from_slice(bytes);
    }
    if growth > 0 {
        if attached {
            store.bytes_used += growth;
        } else {
            store.detached_bytes += growth;
        }
    }
    drop(store);
    ramfs_handle_set_cursor(handle, i64::try_from(end).unwrap_or(i64::MAX));
    bytes.len() as i64
}

pub(crate) fn ramfs_buffer_want(cap: i64, off: i64, len: i64) -> Option<i64> {
    if off < 0 || off > cap {
        return None;
    }
    let want = if len == -1 { cap - off } else { len };
    if want < 0 || off.checked_add(want).is_none_or(|end| end > cap) {
        return None;
    }
    Some(want)
}

fn ramfs_buffer_bounds(buf: *mut u8, off: i64, len: i64) -> i64 {
    match ramfs_buffer_want(bytes_len_impl(buf), off, len) {
        Some(want) => want,
        None => unsafe {
            super::super::io::rnx_panic(
                b"byte buffer out of bounds\0".as_ptr(),
                "byte buffer out of bounds".len(),
            );
        },
    }
}

pub(crate) unsafe fn ramfs_file_read_bytes_impl(
    fhandle: *mut u8,
    buf: *mut u8,
    off: i64,
    len: i64,
) -> i64 {
    if ramfs_handle_ref(fhandle).is_none() {
        return -1;
    }
    let want = ramfs_buffer_bounds(buf, off, len);
    if want == 0 {
        return 0;
    }
    let snap = match ramfs_handle_snap(fhandle) {
        Some(snap) => snap,
        None => return -1,
    };
    if !snap.readable {
        return -1;
    }
    let start = if snap.cursor > 0 { snap.cursor as usize } else { 0 };
    let copied = {
        let data = snap.data.lock();
        if start >= data.len() {
            0
        } else {
            let n = (want as usize).min(data.len() - start);
            let dst = &mut bytes_state(buf).data[off as usize..(off + want) as usize];
            dst[..n].copy_from_slice(&data[start..start + n]);
            n
        }
    };
    if copied > 0 {
        ramfs_handle_set_cursor(
            fhandle,
            snap.cursor.saturating_add(copied as i64),
        );
    }
    copied as i64
}

pub(crate) unsafe fn ramfs_file_write_bytes_impl(
    fhandle: *mut u8,
    buf: *mut u8,
    off: i64,
    len: i64,
) -> i64 {
    if ramfs_handle_ref(fhandle).is_none() {
        return -1;
    }
    let want = ramfs_buffer_bounds(buf, off, len);
    if want == 0 {
        return 0;
    }
    let bytes = bytes_state(buf).data[off as usize..(off + want) as usize].to_vec();
    ramfs_handle_write(fhandle, &bytes)
}

pub(crate) unsafe fn ramfs_file_read_text_impl(handle: *mut u8) -> *mut u8 {
    let snap = match ramfs_handle_snap(handle) {
        Some(snap) if snap.readable => snap,
        _ => return alloc_str(""),
    };
    let start = if snap.cursor > 0 { snap.cursor as usize } else { 0 };
    let bytes = snap.data.with(|data| {
        if start >= data.len() {
            Vec::new()
        } else {
            data[start..].to_vec()
        }
    });
    ramfs_handle_set_cursor(handle, i64::try_from(snap.data.with(|data| data.len())).unwrap_or(i64::MAX));
    match core::str::from_utf8(&bytes) {
        Ok(text) => alloc_str(text),
        Err(_) => alloc_str(""),
    }
}

pub(crate) unsafe fn ramfs_file_read_text_err_impl(handle: *mut u8) -> *mut u8 {
    if handle.is_null() {
        return alloc_str("readText failed: closed handle");
    }
    match ramfs_handle_snap(handle) {
        Some(snap) if snap.readable => alloc_str(""),
        _ => alloc_str("readText failed: handle not open for reading"),
    }
}

pub(crate) unsafe fn ramfs_file_write_text_impl(handle: *mut u8, text: *const u8) -> i64 {
    if ramfs_handle_ref(handle).is_none() {
        return -1;
    }
    let bytes = str_bytes(text).to_vec();
    ramfs_handle_write(handle, &bytes)
}

pub(crate) fn ramfs_file_seek_impl(handle: *mut u8, pos: i64) -> i64 {
    if pos < 0 || ramfs_handle_ref(handle).is_none() {
        return -1;
    }
    ramfs_handle_set_cursor(handle, pos);
    0
}

pub(crate) fn ramfs_file_tell_impl(handle: *mut u8) -> i64 {
    match ramfs_handle_snap(handle) {
        Some(snap) => snap.cursor.max(0),
        None => -1,
    }
}

static RAMFS_LAST_FS_ERR: SpinMutex<Option<(String, String, i64, String)>> =
    SpinMutex::new(None);

fn ramfs_note_fs_err(verb: &str, raw: &str, mode: i64, result: &Result<i64, String>) {
    let text = match result {
        Ok(_) => String::new(),
        Err(text) => text.clone(),
    };
    RAMFS_LAST_FS_ERR.with_mut(|last| {
        *last = Some((verb.to_string(), raw.to_string(), mode, text));
    });
}

fn ramfs_cached_fs_err(verb: &str, raw: &str, mode: i64) -> Option<String> {
    RAMFS_LAST_FS_ERR.with(|last| match last.as_ref() {
        Some((cached_verb, cached_raw, cached_mode, text))
            if cached_verb == verb && cached_raw == raw && *cached_mode == mode =>
        {
            Some(text.clone())
        }
        _ => None,
    })
}

fn ramfs_read_data(raw: &str, verb: &str) -> Result<Vec<u8>, String> {
    let key = ramfs_resolve(raw).map_err(|reason| ramfs_error_text(verb, raw, reason))?;
    let node_arc = {
        let mut store = RAMFS.lock();
        store.ensure_root();
        match store.map.get(&key) {
            None => return Err(ramfs_error_text(verb, raw, RAMFS_ERR_ENOENT)),
            Some(node) if node.kind == RamfsKind::Dir => {
                return Err(ramfs_error_text(verb, raw, RAMFS_ERR_EISDIR));
            }
            Some(node) => node.data.clone(),
        }
    };
    Ok(node_arc.with(|data| data.clone()))
}

fn ramfs_write_one_shot(
    raw: &str,
    data: &[u8],
    mode: i64,
    verb: &str,
    apply: bool,
) -> Result<i64, String> {
    let key = ramfs_resolve(raw).map_err(|reason| ramfs_error_text(verb, raw, reason))?;
    let mut store = RAMFS.lock();
    store.ensure_root();
    let existing = store.map.get(&key);
    if let Some(node) = existing {
        if node.kind == RamfsKind::Dir {
            return Err(ramfs_error_text(verb, raw, RAMFS_ERR_EISDIR));
        }
        if mode == 0 {
            return Err(ramfs_error_text(verb, raw, RAMFS_ERR_EEXIST));
        }
        let old_len = node.len();
        let new_len = match mode {
            1 => old_len.max(data.len()),
            3 => old_len + data.len(),
            _ => data.len(),
        };
        let replaced = key.len() + old_len;
        let new_charge = key.len() + new_len;
        if !ramfs_can_store(store.total_used(), replaced, new_charge) {
            return Err(ramfs_error_text(verb, raw, RAMFS_ERR_ENOSPC));
        }
        if apply {
            let arc = node.data.clone();
            {
                let mut bytes = arc.lock();
                match mode {
                    1 => {
                        if data.len() > bytes.len() {
                            bytes.resize(data.len(), 0);
                        }
                        bytes[..data.len()].copy_from_slice(data);
                    }
                    3 => bytes.extend_from_slice(data),
                    _ => *bytes = data.to_vec(),
                }
            }
            store.bytes_used = store.bytes_used - replaced + new_charge;
        }
        return Ok(data.len() as i64);
    }
    if let Some(reason) = ramfs_parent_reason(&store, &key) {
        return Err(ramfs_error_text(verb, raw, reason));
    }
    if !ramfs_node_fits(store.map.len()) {
        return Err(ramfs_error_text(verb, raw, RAMFS_ERR_ENOSPC));
    }
    let new_charge = key.len() + data.len();
    if !ramfs_can_store(store.total_used(), 0, new_charge) {
        return Err(ramfs_error_text(verb, raw, RAMFS_ERR_ENOSPC));
    }
    if apply {
        store.bytes_used += new_charge;
        store.map.insert(key, RamfsNode::file(data.to_vec()));
    }
    Ok(data.len() as i64)
}

fn ramfs_kind_of(raw: &str) -> Option<RamfsKind> {
    let key = ramfs_resolve(raw).ok()?;
    let mut store = RAMFS.lock();
    store.ensure_root();
    store.map.get(&key).map(|node| node.kind)
}

fn ramfs_stat_impl(raw: &str) -> Result<[i64; 6], String> {
    let key = ramfs_resolve(raw).map_err(|reason| ramfs_error_text("stat", raw, reason))?;
    let mut store = RAMFS.lock();
    store.ensure_root();
    match store.map.get(&key) {
        Some(node) => Ok([
            node.len() as i64,
            i64::from(node.kind == RamfsKind::File),
            i64::from(node.kind == RamfsKind::Dir),
            0,
            0,
            node.mode as i64,
        ]),
        None => Err(ramfs_error_text("stat", raw, ramfs_lookup_reason(&store, &key))),
    }
}

fn ramfs_children_of(store: &RamfsStore, key: &str) -> Vec<(String, bool)> {
    let prefix = if key == "/" {
        String::from("/")
    } else {
        alloc::format!("{key}/")
    };
    let mut out = Vec::new();
    for (k, node) in store.map.range(prefix.clone()..) {
        if !k.starts_with(&prefix) {
            break;
        }
        let rest = &k[prefix.len()..];
        if !rest.is_empty() && !rest.contains('/') {
            out.push((rest.to_string(), node.kind == RamfsKind::Dir));
        }
    }
    out
}

fn ramfs_read_dir_impl(raw: &str) -> Result<Vec<String>, String> {
    let key = ramfs_resolve(raw).map_err(|reason| ramfs_error_text("readDir", raw, reason))?;
    let mut store = RAMFS.lock();
    store.ensure_root();
    match store.map.get(&key) {
        Some(node) if node.kind == RamfsKind::Dir => {
            Ok(ramfs_children_of(&store, &key).into_iter().map(|(name, _)| name).collect())
        }
        Some(_) => Err(ramfs_error_text("readDir", raw, RAMFS_ERR_ENOTDIR)),
        None => Err(ramfs_error_text("readDir", raw, ramfs_lookup_reason(&store, &key))),
    }
}

fn ramfs_glob_match(pat: &[u8], name: &[u8]) -> bool {
    let (mut px, mut nx) = (0usize, 0usize);
    let (mut star, mut mark) = (None, 0usize);
    while nx < name.len() {
        if px < pat.len() && (pat[px] == b'?' || pat[px] == name[nx]) {
            px += 1;
            nx += 1;
        } else if px < pat.len() && pat[px] == b'*' {
            star = Some(px);
            mark = nx;
            px += 1;
        } else if let Some(s) = star {
            px = s + 1;
            mark += 1;
            nx = mark;
        } else {
            return false;
        }
    }
    while px < pat.len() && pat[px] == b'*' {
        px += 1;
    }
    px == pat.len()
}

fn ramfs_glob_exists(path: &str) -> bool {
    let Ok(key) = ramfs_resolve(path) else {
        return false;
    };
    let mut store = RAMFS.lock();
    store.ensure_root();
    store.map.contains_key(&key)
}

fn ramfs_glob_children(base: &str) -> Result<Vec<(String, bool)>, String> {
    let key = ramfs_resolve(base)
        .map_err(|reason| alloc::format!("glob failed for `{base}`: {reason}"))?;
    let mut store = RAMFS.lock();
    store.ensure_root();
    match store.map.get(&key) {
        Some(node) if node.kind == RamfsKind::Dir => Ok(ramfs_children_of(&store, &key)),
        Some(_) => Err(alloc::format!("glob failed for `{base}`: {RAMFS_ERR_ENOTDIR}")),
        None => Err(alloc::format!("glob failed for `{base}`: {RAMFS_ERR_ENOENT}")),
    }
}

fn ramfs_glob_walk(base: &str, comps: &[&str], out: &mut Vec<String>) -> Result<(), String> {
    if comps.is_empty() {
        if ramfs_glob_exists(base) {
            out.push(base.to_string());
        }
        return Ok(());
    }
    if comps[0] == "**" {
        ramfs_glob_walk(base, &comps[1..], out)?;
        let dirs: Vec<String> = ramfs_glob_children(base)?
            .into_iter()
            .filter(|(_, is_dir)| *is_dir)
            .map(|(name, _)| name)
            .collect();
        for dir in dirs {
            ramfs_glob_walk(&alloc::format!("{base}/{dir}"), comps, out)?;
        }
        return Ok(());
    }
    if !comps[0].bytes().any(|b| b == b'*' || b == b'?') {
        let next = if base == "/" {
            alloc::format!("/{0}", comps[0])
        } else if base.is_empty() {
            comps[0].to_string()
        } else {
            alloc::format!("{base}/{0}", comps[0])
        };
        if ramfs_glob_exists(&next) {
            return ramfs_glob_walk(&next, &comps[1..], out);
        }
        return Ok(());
    }
    let names: Vec<String> = ramfs_glob_children(base)?
        .into_iter()
        .filter(|(name, _)| ramfs_glob_match(comps[0].as_bytes(), name.as_bytes()))
        .map(|(name, _)| name)
        .collect();
    for name in names {
        let next = if base.is_empty() {
            name
        } else {
            alloc::format!("{base}/{name}")
        };
        ramfs_glob_walk(&next, &comps[1..], out)?;
    }
    Ok(())
}

fn ramfs_glob_impl(pattern: &str) -> Result<Vec<String>, String> {
    if pattern.is_empty() {
        return Err("glob pattern must not be empty".to_string());
    }
    let absolute = pattern.starts_with('/');
    let comps: Vec<&str> = pattern.split('/').filter(|c| !c.is_empty()).collect();
    let mut literal = 0usize;
    while literal < comps.len()
        && !comps[literal].bytes().any(|b| b == b'*' || b == b'?')
        && comps[literal] != "**"
    {
        literal += 1;
    }
    let mut base = if absolute {
        "/".to_string()
    } else {
        String::new()
    };
    for comp in comps[..literal].iter() {
        if base == "/" {
            base.push_str(comp);
        } else if base.is_empty() {
            base.push_str(comp);
        } else {
            base.push('/');
            base.push_str(comp);
        }
    }
    if base.is_empty() {
        base.push('.');
    }
    if literal == comps.len() {
        if ramfs_glob_exists(pattern) {
            return Ok(alloc::vec![pattern.to_string()]);
        }
        return Ok(Vec::new());
    }
    if literal > 0 && !ramfs_glob_exists(&base) {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    ramfs_glob_walk(&base, &comps[literal..], &mut out)?;
    out.sort();
    Ok(out)
}

fn ramfs_canonicalize_impl(raw: &str) -> Result<String, String> {
    let key =
        ramfs_resolve(raw).map_err(|reason| ramfs_error_text("canonicalize", raw, reason))?;
    let mut store = RAMFS.lock();
    store.ensure_root();
    if store.map.contains_key(&key) {
        Ok(key)
    } else {
        Err(ramfs_error_text("canonicalize", raw, ramfs_lookup_reason(&store, &key)))
    }
}

fn ramfs_read_link_impl(raw: &str) -> Result<String, String> {
    let key =
        ramfs_resolve(raw).map_err(|reason| ramfs_error_text("readLink", raw, reason))?;
    let mut store = RAMFS.lock();
    store.ensure_root();
    if store.map.contains_key(&key) {
        Err(ramfs_error_text("readLink", raw, RAMFS_ERR_EINVAL))
    } else {
        Err(ramfs_error_text("readLink", raw, ramfs_lookup_reason(&store, &key)))
    }
}

fn ramfs_mkdir_impl(raw: &str, recursive: bool) -> Result<(), String> {
    let key = ramfs_resolve(raw).map_err(|reason| ramfs_error_text("mkdir", raw, reason))?;
    let mut store = RAMFS.lock();
    store.ensure_root();
    if key == "/" {
        if recursive {
            return Ok(());
        }
        return Err(ramfs_error_text("mkdir", raw, RAMFS_ERR_EEXIST));
    }
    if !recursive {
        if store.map.contains_key(&key) {
            return Err(ramfs_error_text("mkdir", raw, RAMFS_ERR_EEXIST));
        }
        if let Some(reason) = ramfs_parent_reason(&store, &key) {
            return Err(ramfs_error_text("mkdir", raw, reason));
        }
        if !ramfs_node_fits(store.map.len())
            || !ramfs_can_store(store.total_used(), 0, key.len())
        {
            return Err(ramfs_error_text("mkdir", raw, RAMFS_ERR_ENOSPC));
        }
        store.bytes_used += key.len();
        store.map.insert(key, RamfsNode::dir());
        return Ok(());
    }
    let mut prefix = String::new();
    for segment in key.split('/').filter(|s| !s.is_empty()) {
        prefix.push('/');
        prefix.push_str(segment);
        match store.map.get(&prefix) {
            Some(node) if node.kind == RamfsKind::Dir => {}
            Some(_) => {
                let reason = if prefix == key {
                    RAMFS_ERR_EEXIST
                } else {
                    RAMFS_ERR_ENOTDIR
                };
                return Err(ramfs_error_text("mkdir", raw, reason));
            }
            None => {
                if !ramfs_node_fits(store.map.len())
                    || !ramfs_can_store(store.total_used(), 0, prefix.len())
                {
                    return Err(ramfs_error_text("mkdir", raw, RAMFS_ERR_ENOSPC));
                }
                store.bytes_used += prefix.len();
                store.map.insert(prefix.clone(), RamfsNode::dir());
            }
        }
    }
    Ok(())
}

fn ramfs_remove_impl(raw: &str) -> Result<bool, String> {
    let key = match ramfs_resolve(raw) {
        Ok(key) => key,
        Err(RAMFS_ERR_ENOENT) if raw.is_empty() => return Ok(false),
        Err(reason) => return Err(ramfs_error_text("remove", raw, reason)),
    };
    let mut store = RAMFS.lock();
    store.ensure_root();
    if key == "/" {
        return Err(ramfs_error_text("remove", raw, RAMFS_ERR_EBUSY));
    }
    match store.map.get(&key).map(|node| node.kind) {
        None => {
            if ramfs_ancestor_is_file(&store, &key) {
                Err(ramfs_error_text("remove", raw, RAMFS_ERR_ENOTDIR))
            } else {
                Ok(false)
            }
        }
        Some(RamfsKind::File) => {
            ramfs_remove_entry_locked(&mut store, &key);
            Ok(true)
        }
        Some(RamfsKind::Dir) => {
            if ramfs_has_children(&store, &key) {
                Err(ramfs_error_text("remove", raw, RAMFS_ERR_ENOTEMPTY))
            } else {
                ramfs_remove_entry_locked(&mut store, &key);
                Ok(true)
            }
        }
    }
}

fn ramfs_remove_all_impl(raw: &str) -> Result<bool, String> {
    let key = match ramfs_resolve(raw) {
        Ok(key) => key,
        Err(RAMFS_ERR_ENOENT) if raw.is_empty() => return Ok(false),
        Err(reason) => return Err(ramfs_error_text("removeAll", raw, reason)),
    };
    let mut store = RAMFS.lock();
    store.ensure_root();
    if key == "/" {
        return Err(ramfs_error_text("removeAll", raw, RAMFS_ERR_EBUSY));
    }
    match store.map.get(&key).map(|node| node.kind) {
        None => {
            if ramfs_ancestor_is_file(&store, &key) {
                Err(ramfs_error_text("removeAll", raw, RAMFS_ERR_ENOTDIR))
            } else {
                Ok(false)
            }
        }
        Some(RamfsKind::File) => {
            ramfs_remove_entry_locked(&mut store, &key);
            Ok(true)
        }
        Some(RamfsKind::Dir) => {
            let mut keys = ramfs_subtree_keys(&store, &key);
            keys.sort_by_key(|k| core::cmp::Reverse(k.matches('/').count()));
            for k in &keys {
                ramfs_remove_entry_locked(&mut store, k);
            }
            Ok(true)
        }
    }
}

fn ramfs_copy_core(src: &str, dst: &str) -> Result<(), &'static str> {
    let mut store = RAMFS.lock();
    store.ensure_root();
    let src_kind = match store.map.get(src) {
        Some(node) => node.kind,
        None => return Err(ramfs_lookup_reason(&store, src)),
    };
    if src_kind == RamfsKind::Dir {
        return Err("the source path is neither a regular file nor a symlink to a regular file");
    }
    if src == dst {
        let node = store.map.get_mut(dst).expect("src checked above");
        let old_len = node.len();
        node.data.with_mut(|data| data.clear());
        store.bytes_used = store.bytes_used.saturating_sub(old_len);
        return Ok(());
    }
    if let Some(node) = store.map.get(dst) {
        if node.kind == RamfsKind::Dir {
            return Err(RAMFS_ERR_EISDIR);
        }
    }
    if let Some(reason) = ramfs_parent_reason(&store, dst) {
        return Err(reason);
    }
    let (data, mode) = {
        let node = store.map.get(src).expect("src checked above");
        (node.data.with(|bytes| bytes.clone()), node.mode)
    };
    let new_charge = dst.len() + data.len();
    let total_used = store.total_used();
    if let Some(node) = store.map.get_mut(dst) {
        let replaced = node.charge(dst);
        if !ramfs_can_store(total_used, replaced, new_charge) {
            return Err(RAMFS_ERR_ENOSPC);
        }
        node.data.with_mut(|bytes| *bytes = data);
        node.mode = mode;
        store.bytes_used = store.bytes_used - replaced + new_charge;
        return Ok(());
    }
    if !ramfs_node_fits(store.map.len()) || !ramfs_can_store(store.total_used(), 0, new_charge) {
        return Err(RAMFS_ERR_ENOSPC);
    }
    store.bytes_used += new_charge;
    store.map.insert(
        dst.to_string(),
        RamfsNode { kind: RamfsKind::File, mode, data: Arc::new(SpinMutex::new(data)) },
    );
    Ok(())
}

fn ramfs_copy_impl(from: &str, to: &str, mode: i64) -> Result<(), String> {
    let fmt = |reason: &str| ramfs_error_text_two("copy", from, to, reason);
    let src = ramfs_resolve(from).map_err(fmt)?;
    let dst = ramfs_resolve(to).map_err(fmt)?;
    if mode == 1 {
        let mut store = RAMFS.lock();
        store.ensure_root();
        if store.map.contains_key(&dst) {
            return Ok(());
        }
    }
    ramfs_copy_core(&src, &dst).map_err(fmt)
}

fn ramfs_move_subtree_locked(store: &mut RamfsStore, src: &str, dst: &str) {
    let keys = ramfs_subtree_keys(store, src);
    let mut moved: Vec<(String, RamfsNode)> = Vec::new();
    for k in &keys {
        if let Some(node) = store.map.remove(k) {
            store.bytes_used = store.bytes_used.saturating_sub(node.charge(k));
            moved.push((k.clone(), node));
        }
    }
    for (k, node) in moved {
        let new_key = alloc::format!("{dst}{}", &k[src.len()..]);
        store.bytes_used += node.charge(&new_key);
        store.map.insert(new_key, node);
    }
}

fn ramfs_rename_core(src: &str, dst: &str) -> Result<(), &'static str> {
    let mut store = RAMFS.lock();
    store.ensure_root();
    if src == dst {
        return if store.map.contains_key(src) {
            Ok(())
        } else {
            Err(ramfs_lookup_reason(&store, src))
        };
    }
    let src_kind = match store.map.get(src) {
        Some(node) => node.kind,
        None => return Err(ramfs_lookup_reason(&store, src)),
    };
    if src == "/" {
        return Err(RAMFS_ERR_EBUSY);
    }
    if let Some(reason) = ramfs_parent_reason(&store, dst) {
        return Err(reason);
    }
    if src_kind == RamfsKind::Dir && dst.starts_with(&alloc::format!("{src}/")) {
        return Err(RAMFS_ERR_EINVAL);
    }
    match store.map.get(dst).map(|node| node.kind) {
        Some(RamfsKind::Dir) if src_kind == RamfsKind::File => Err(RAMFS_ERR_EISDIR),
        Some(RamfsKind::File) if src_kind == RamfsKind::Dir => Err(RAMFS_ERR_ENOTDIR),
        Some(RamfsKind::Dir) => {
            if ramfs_has_children(&store, dst) {
                Err(RAMFS_ERR_ENOTEMPTY)
            } else {
                ramfs_remove_entry_locked(&mut store, dst);
                ramfs_move_subtree_locked(&mut store, src, dst);
                Ok(())
            }
        }
        Some(RamfsKind::File) => {
            ramfs_remove_entry_locked(&mut store, dst);
            ramfs_move_subtree_locked(&mut store, src, dst);
            Ok(())
        }
        None => {
            ramfs_move_subtree_locked(&mut store, src, dst);
            Ok(())
        }
    }
}

fn ramfs_rename_impl(from: &str, to: &str) -> Result<(), String> {
    let fmt = |reason: &str| ramfs_error_text_two("rename", from, to, reason);
    let src = ramfs_resolve(from).map_err(fmt)?;
    let dst = ramfs_resolve(to).map_err(fmt)?;
    ramfs_rename_core(&src, &dst).map_err(fmt)
}

fn ramfs_move_impl(from: &str, to: &str) -> Result<(), String> {
    let fmt = |reason: &str| ramfs_error_text_two("move", from, to, reason);
    let src = ramfs_resolve(from).map_err(fmt)?;
    let dst = ramfs_resolve(to).map_err(fmt)?;
    if ramfs_rename_core(&src, &dst).is_ok() {
        return Ok(());
    }
    ramfs_copy_core(&src, &dst).map_err(fmt)?;
    let mut store = RAMFS.lock();
    store.ensure_root();
    ramfs_remove_entry_locked(&mut store, &src);
    Ok(())
}

fn ramfs_truncate_impl(raw: &str, len: i64) -> Result<(), String> {
    if len < 0 {
        return Err(alloc::format!("truncate failed for `{raw}`: negative length {len}"));
    }
    let key = ramfs_resolve(raw).map_err(|reason| ramfs_error_text("truncate", raw, reason))?;
    let mut store = RAMFS.lock();
    store.ensure_root();
    let total_used = store.total_used();
    match store.map.get_mut(&key) {
        Some(node) if node.kind == RamfsKind::Dir => {
            Err(ramfs_error_text("truncate", raw, RAMFS_ERR_EISDIR))
        }
        Some(node) => {
            let old_len = node.len();
            let new_len = len as usize;
            let replaced = key.len() + old_len;
            let new_charge = key.len() + new_len;
            if !ramfs_can_store(total_used, replaced, new_charge) {
                return Err(ramfs_error_text("truncate", raw, RAMFS_ERR_ENOSPC));
            }
            node.data.with_mut(|data| data.resize(new_len, 0));
            if new_len >= old_len {
                store.bytes_used += new_len - old_len;
            } else {
                store.bytes_used -= old_len - new_len;
            }
            Ok(())
        }
        None => Err(ramfs_error_text("truncate", raw, ramfs_lookup_reason(&store, &key))),
    }
}

fn ramfs_chmod_impl(raw: &str, mode: i64) -> Result<(), String> {
    let key = ramfs_resolve(raw).map_err(|reason| ramfs_error_text("chmod", raw, reason))?;
    let mut store = RAMFS.lock();
    store.ensure_root();
    match store.map.get_mut(&key) {
        Some(node) => {
            node.mode = mode as u32;
            Ok(())
        }
        None => Err(ramfs_error_text("chmod", raw, ramfs_lookup_reason(&store, &key))),
    }
}

fn ramfs_fsync_impl(raw: &str) -> Result<(), String> {
    let key = ramfs_resolve(raw).map_err(|reason| ramfs_error_text("fsync", raw, reason))?;
    let mut store = RAMFS.lock();
    store.ensure_root();
    if store.map.contains_key(&key) {
        Ok(())
    } else {
        Err(ramfs_error_text("fsync", raw, ramfs_lookup_reason(&store, &key)))
    }
}

fn ramfs_str_array(items: &[String]) -> *mut u8 {
    unsafe {
        let out = rnx_array_new(items.len(), 8);
        if out.is_null() {
            return out;
        }
        for item in items {
            rnx_array_push(out, alloc_str(item) as u64, 8);
        }
        out
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_exists(path: *const u8) -> bool {
    ramfs_kind_of(&native_str(path)).is_some()
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_is_file(path: *const u8) -> bool {
    ramfs_kind_of(&native_str(path)) == Some(RamfsKind::File)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_is_dir(path: *const u8) -> bool {
    ramfs_kind_of(&native_str(path)) == Some(RamfsKind::Dir)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_stat_err(path: *const u8) -> *mut u8 {
    match ramfs_stat_impl(&native_str(path)) {
        Ok(_) => alloc_str(""),
        Err(text) => alloc_str(&text),
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_stat(path: *const u8) -> *mut u8 {
    let fields = ramfs_stat_impl(&native_str(path)).unwrap_or([0; 6]);
    unsafe {
        let out = rnx_array_new(fields.len(), 8);
        if out.is_null() {
            return out;
        }
        for v in fields {
            rnx_array_push(out, v as u64, 8);
        }
        out
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_read_dir(path: *const u8) -> *mut u8 {
    match ramfs_read_dir_impl(&native_str(path)) {
        Ok(items) => ramfs_str_array(&items),
        Err(_) => ramfs_str_array(&[]),
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_read_dir_err(path: *const u8) -> *mut u8 {
    match ramfs_read_dir_impl(&native_str(path)) {
        Ok(_) => alloc_str(""),
        Err(text) => alloc_str(&text),
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_glob(pattern: *const u8) -> *mut u8 {
    match ramfs_glob_impl(&native_str(pattern)) {
        Ok(items) => ramfs_str_array(&items),
        Err(_) => ramfs_str_array(&[]),
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_glob_err(pattern: *const u8) -> *mut u8 {
    match ramfs_glob_impl(&native_str(pattern)) {
        Ok(_) => alloc_str(""),
        Err(text) => alloc_str(&text),
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_read_link(path: *const u8) -> *mut u8 {
    match ramfs_read_link_impl(&native_str(path)) {
        Ok(target) => alloc_str(&target),
        Err(_) => alloc_str(""),
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_read_link_err(path: *const u8) -> *mut u8 {
    match ramfs_read_link_impl(&native_str(path)) {
        Ok(_) => alloc_str(""),
        Err(text) => alloc_str(&text),
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_canonicalize(path: *const u8) -> *mut u8 {
    match ramfs_canonicalize_impl(&native_str(path)) {
        Ok(p) => alloc_str(&p),
        Err(_) => alloc_str(""),
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_canonicalize_err(path: *const u8) -> *mut u8 {
    match ramfs_canonicalize_impl(&native_str(path)) {
        Ok(_) => alloc_str(""),
        Err(text) => alloc_str(&text),
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_mkdir_err(path: *const u8, recursive: i64) -> *mut u8 {
    match ramfs_mkdir_impl(&native_str(path), recursive != 0) {
        Ok(()) => alloc_str(""),
        Err(text) => alloc_str(&text),
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_remove(path: *const u8) -> bool {
    ramfs_remove_impl(&native_str(path)).unwrap_or(false)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_remove_err(path: *const u8) -> *mut u8 {
    match ramfs_remove_impl(&native_str(path)) {
        Ok(_) => alloc_str(""),
        Err(text) => alloc_str(&text),
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_remove_all(path: *const u8) -> bool {
    ramfs_remove_all_impl(&native_str(path)).unwrap_or(false)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_remove_all_err(path: *const u8) -> *mut u8 {
    match ramfs_remove_all_impl(&native_str(path)) {
        Ok(_) => alloc_str(""),
        Err(text) => alloc_str(&text),
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_copy_err(from: *const u8, to: *const u8, mode: i64) -> *mut u8 {
    match ramfs_copy_impl(&native_str(from), &native_str(to), mode) {
        Ok(()) => alloc_str(""),
        Err(text) => alloc_str(&text),
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_rename_err(from: *const u8, to: *const u8) -> *mut u8 {
    match ramfs_rename_impl(&native_str(from), &native_str(to)) {
        Ok(()) => alloc_str(""),
        Err(text) => alloc_str(&text),
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_move_err(from: *const u8, to: *const u8) -> *mut u8 {
    match ramfs_move_impl(&native_str(from), &native_str(to)) {
        Ok(()) => alloc_str(""),
        Err(text) => alloc_str(&text),
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_truncate_err(path: *const u8, len: i64) -> *mut u8 {
    match ramfs_truncate_impl(&native_str(path), len) {
        Ok(()) => alloc_str(""),
        Err(text) => alloc_str(&text),
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_chmod_err(path: *const u8, mode: i64) -> *mut u8 {
    match ramfs_chmod_impl(&native_str(path), mode) {
        Ok(()) => alloc_str(""),
        Err(text) => alloc_str(&text),
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_symlink_err(target: *const u8, link: *const u8) -> *mut u8 {
    let _ = (target, link);
    alloc_str("symlink is not supported on this target")
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_fsync_err(path: *const u8) -> *mut u8 {
    match ramfs_fsync_impl(&native_str(path)) {
        Ok(()) => alloc_str(""),
        Err(text) => alloc_str(&text),
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_read_text(path: *const u8) -> *mut u8 {
    let raw = native_str(path);
    match ramfs_read_data(&raw, "readText") {
        Ok(bytes) => match core::str::from_utf8(&bytes) {
            Ok(text) => alloc_str(text),
            Err(_) => alloc_str(""),
        },
        Err(_) => alloc_str(""),
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_read_text_err(path: *const u8) -> *mut u8 {
    let raw = native_str(path);
    match ramfs_read_data(&raw, "readText") {
        Ok(bytes) => {
            if core::str::from_utf8(&bytes).is_ok() {
                alloc_str("")
            } else {
                alloc_str(&ramfs_error_text(
                    "readText",
                    &raw,
                    "stream did not contain valid UTF-8",
                ))
            }
        }
        Err(text) => alloc_str(&text),
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_write_text(path: *const u8, text: *const u8, mode: i64) -> i64 {
    let raw = native_str(path);
    let bytes = str_bytes(text).to_vec();
    let result = ramfs_write_one_shot(&raw, &bytes, mode, "writeText", true);
    let out = result.as_ref().map_or(-1, |len| *len);
    ramfs_note_fs_err("writeText", &raw, mode, &result);
    out
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_write_text_err(path: *const u8, text: *const u8, mode: i64) -> *mut u8 {
    let raw = native_str(path);
    if let Some(text) = ramfs_cached_fs_err("writeText", &raw, mode) {
        return alloc_str(&text);
    }
    let bytes = str_bytes(text).to_vec();
    match ramfs_write_one_shot(&raw, &bytes, mode, "writeText", false) {
        Ok(_) => alloc_str(""),
        Err(text) => alloc_str(&text),
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_read_bytes(path: *const u8) -> *mut u8 {
    let raw = native_str(path);
    match ramfs_read_data(&raw, "readBytes") {
        Ok(data) => Box::into_raw(Box::new(ByteBufferState { data })) as *mut u8,
        Err(_) => core::ptr::null_mut(),
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_read_bytes_err(path: *const u8) -> *mut u8 {
    let raw = native_str(path);
    match ramfs_read_data(&raw, "readBytes") {
        Ok(_) => alloc_str(""),
        Err(text) => alloc_str(&text),
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_write_bytes(path: *const u8, buf: *mut u8, mode: i64) -> i64 {
    let raw = native_str(path);
    let bytes = bytes_state(buf).data.clone();
    let result = ramfs_write_one_shot(&raw, &bytes, mode, "writeBytes", true);
    let out = result.as_ref().map_or(-1, |len| *len);
    ramfs_note_fs_err("writeBytes", &raw, mode, &result);
    out
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_write_bytes_err(path: *const u8, buf: *mut u8, mode: i64) -> *mut u8 {
    let raw = native_str(path);
    if let Some(text) = ramfs_cached_fs_err("writeBytes", &raw, mode) {
        return alloc_str(&text);
    }
    let bytes = bytes_state(buf).data.clone();
    match ramfs_write_one_shot(&raw, &bytes, mode, "writeBytes", false) {
        Ok(_) => alloc_str(""),
        Err(text) => alloc_str(&text),
    }
}
static FS_POOL_DEPTH: core::sync::atomic::AtomicI64 = core::sync::atomic::AtomicI64::new(0);

pub(crate) fn fs_pool_depth_apply(current: i64, delta: i64) -> i64 {
    current.wrapping_add(delta).max(0)
}

pub fn fs_pool_depth_impl(delta: i64) -> i64 {
    use core::sync::atomic::Ordering;
    loop {
        let current = FS_POOL_DEPTH.load(Ordering::Relaxed);
        let next = fs_pool_depth_apply(current, delta);
        if FS_POOL_DEPTH
            .compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            return next;
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_pool_depth(delta: i64) -> i64 {
    fs_pool_depth_impl(delta)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_mmap(path: *const u8, mode: i64) -> *mut u8 { core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_mmap_err(path: *const u8, mode: i64) -> *mut u8 { core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_mmap_anon(len: i64) -> *mut u8 { core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_mmap_anon_err(len: i64) -> *mut u8 { core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_mmap_addr(handle: *mut u8) -> i64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_mmap_len(handle: *mut u8) -> i64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_mmap_flush(handle: *mut u8) {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_fs_mmap_close(handle: *mut u8) {}

#[cfg(test)]
mod tests {
    use super::*;
    use core::sync::atomic::Ordering;

    #[test]
    fn pool_depth_apply_matches_hosted_clamp_and_wrap() {
        assert_eq!(fs_pool_depth_apply(0, 0), 0);
        assert_eq!(fs_pool_depth_apply(0, 1), 1);
        assert_eq!(fs_pool_depth_apply(1, 1), 2);
        assert_eq!(fs_pool_depth_apply(2, 0), 2);
        assert_eq!(fs_pool_depth_apply(2, -1), 1);
        assert_eq!(fs_pool_depth_apply(1, -5), 0);
        assert_eq!(fs_pool_depth_apply(0, i64::MIN), 0);
        assert_eq!(fs_pool_depth_apply(5, i64::MIN), 0);
        assert_eq!(fs_pool_depth_apply(i64::MAX, 1), 0);
    }

    #[test]
    fn pool_depth_nests_and_clamps_freestanding() {
        FS_POOL_DEPTH.store(0, Ordering::Relaxed);
        unsafe {
            assert_eq!(rnx_fs_pool_depth(0), 0);
            assert_eq!(rnx_fs_pool_depth(1), 1);
            assert_eq!(rnx_fs_pool_depth(1), 2);
            assert_eq!(rnx_fs_pool_depth(0), 2);
            assert_eq!(rnx_fs_pool_depth(-1), 1);
            assert_eq!(rnx_fs_pool_depth(-5), 0);
            assert_eq!(rnx_fs_pool_depth(i64::MAX), i64::MAX);
            assert_eq!(rnx_fs_pool_depth(1), 0);
            assert_eq!(rnx_fs_pool_depth(-1), 0);
        }
        FS_POOL_DEPTH.store(0, Ordering::Relaxed);
    }

    #[test]
    fn ramfs_normalize_resolves_lexically_with_cwd() {
        assert_eq!(ramfs_normalize("", "/"), Some("/".to_string()));
        assert_eq!(ramfs_normalize("", "/work"), Some("/work".to_string()));
        assert_eq!(ramfs_normalize("", ""), Some("/".to_string()));
        assert_eq!(ramfs_normalize(".", "/work"), Some("/work".to_string()));
        assert_eq!(ramfs_normalize("./a", "/work"), Some("/work/a".to_string()));
        assert_eq!(ramfs_normalize("a/b", "/work"), Some("/work/a/b".to_string()));
        assert_eq!(ramfs_normalize("..", "/work"), Some("/".to_string()));
        assert_eq!(ramfs_normalize("..", "/"), Some("/".to_string()));
        assert_eq!(ramfs_normalize("a/../../b", "/work/sub"), Some("/work/b".to_string()));
        assert_eq!(ramfs_normalize("a", "/work/../other"), Some("/other/a".to_string()));
    }

    #[test]
    fn ramfs_normalize_collapses_slashes_and_clamps_at_root() {
        assert_eq!(ramfs_normalize("/", "/work"), Some("/".to_string()));
        assert_eq!(ramfs_normalize("//a///b//", "/"), Some("/a/b".to_string()));
        assert_eq!(ramfs_normalize("/a/b/", "/"), Some("/a/b".to_string()));
        assert_eq!(ramfs_normalize("/file/", "/"), Some("/file".to_string()));
        assert_eq!(ramfs_normalize("/a/./b/../c", "/"), Some("/a/c".to_string()));
        assert_eq!(ramfs_normalize("/..", "/"), Some("/".to_string()));
        assert_eq!(ramfs_normalize("/../a", "/"), Some("/a".to_string()));
        assert_eq!(ramfs_normalize("/.../..a", "/"), Some("/.../..a".to_string()));
    }

    #[test]
    fn ramfs_normalize_enforces_path_cap() {
        let at_cap = alloc::format!("/{}", "a".repeat(RAMFS_PATH_MAX - 1));
        assert_eq!(at_cap.len(), RAMFS_PATH_MAX);
        assert_eq!(ramfs_normalize(&at_cap, "/"), Some(at_cap));
        let over_cap = alloc::format!("/{}", "a".repeat(RAMFS_PATH_MAX));
        assert_eq!(ramfs_normalize(&over_cap, "/"), None);
        let long_cwd = alloc::format!("/{}", "a".repeat(RAMFS_PATH_MAX));
        assert_eq!(ramfs_normalize("a", &long_cwd), None);
    }

    #[test]
    fn ramfs_normalize_absolute_requires_absolute_input() {
        assert_eq!(ramfs_normalize_absolute(""), None);
        assert_eq!(ramfs_normalize_absolute("a/b"), None);
        assert_eq!(ramfs_normalize_absolute("/a//b/"), Some("/a/b".to_string()));
        assert_eq!(ramfs_normalize_absolute("/"), Some("/".to_string()));
    }

    #[test]
    fn ramfs_can_store_is_all_or_nothing() {
        assert!(ramfs_can_store(0, 0, RAMFS_CAP_BYTES));
        assert!(!ramfs_can_store(0, 0, RAMFS_CAP_BYTES + 1));
        assert!(ramfs_can_store(RAMFS_CAP_BYTES, 10, 10));
        assert!(!ramfs_can_store(RAMFS_CAP_BYTES, 10, 11));
        assert!(!ramfs_can_store(usize::MAX, 0, 1));
        assert!(!ramfs_can_store(10, 11, 0));
        assert!(ramfs_node_fits(RAMFS_MAX_NODES - 1));
        assert!(!ramfs_node_fits(RAMFS_MAX_NODES));
    }

    #[test]
    fn ramfs_store_root_and_defaults() {
        ramfs_reset_for_test();
        let root = ramfs_get("/").expect("root inode");
        assert_eq!(root.kind, RamfsKind::Dir);
        assert_eq!(root.mode, RAMFS_DIR_MODE);
        assert!(root.data.is_empty());
        assert_eq!(ramfs_node_count(), 1);
        assert_eq!(ramfs_used_bytes(), 1);
        assert!(ramfs_put_file("/a.txt", b"hi"));
        let file = ramfs_get("/a.txt").expect("file inode");
        assert_eq!(file.kind, RamfsKind::File);
        assert_eq!(file.mode, RAMFS_FILE_MODE);
        assert_eq!(file.data, b"hi".to_vec());
        assert_eq!(ramfs_used_bytes(), 1 + "/a.txt".len() + 2);
        assert!(ramfs_put_dir("/d"));
        let dir = ramfs_get("/d").expect("dir inode");
        assert_eq!(dir.kind, RamfsKind::Dir);
        assert_eq!(dir.mode, RAMFS_DIR_MODE);
        ramfs_reset_for_test();
    }

    #[test]
    fn ramfs_store_rejects_kind_conflicts_and_unnormalized_keys() {
        ramfs_reset_for_test();
        assert!(ramfs_put_file("/f", b"x"));
        assert!(!ramfs_put_dir("/f"));
        assert!(ramfs_put_dir("/d"));
        assert!(ramfs_put_dir("/d"));
        assert!(!ramfs_put_file("/d", b"x"));
        assert!(!ramfs_put_file("relative", b"x"));
        assert!(!ramfs_put_file("/a//b", b"x"));
        assert!(!ramfs_put_dir("/a/./b"));
        assert_eq!(ramfs_get("/f").expect("file").kind, RamfsKind::File);
        assert_eq!(ramfs_get("/d").expect("dir").kind, RamfsKind::Dir);
        ramfs_reset_for_test();
    }

    #[test]
    fn ramfs_store_overwrite_and_remove_accounting() {
        ramfs_reset_for_test();
        assert!(ramfs_put_file("/f", b"abcd"));
        assert_eq!(ramfs_used_bytes(), 1 + 2 + 4);
        assert!(ramfs_put_file("/f", b"xy"));
        assert_eq!(ramfs_get("/f").expect("file").data, b"xy".to_vec());
        assert_eq!(ramfs_used_bytes(), 1 + 2 + 2);
        let removed = ramfs_remove("/f").expect("removed file");
        assert_eq!(removed.data, b"xy".to_vec());
        assert_eq!(ramfs_used_bytes(), 1);
        assert_eq!(ramfs_get("/f"), None);
        assert_eq!(ramfs_remove("/f"), None);
        assert_eq!(ramfs_remove("/"), None);
        assert!(ramfs_get("/").is_some());
        ramfs_reset_for_test();
    }

    fn sptr(text: &str) -> *mut u8 {
        alloc_str(text)
    }

    fn stext(ptr: *mut u8) -> String {
        String::from_utf8_lossy(str_bytes(ptr)).into_owned()
    }

    fn fopen(path: &str, mode: i64) -> *mut u8 {
        unsafe { super::super::io::rnx_file_open(sptr(path), mode) }
    }

    fn fclose(handle: *mut u8) {
        unsafe { super::super::io::rnx_file_close(handle) }
    }

    fn byte_buf(data: &[u8]) -> *mut u8 {
        let buf = crate::collections::bytes_alloc_impl(data.len() as i64);
        bytes_state(buf).data.copy_from_slice(data);
        buf
    }

    fn buf_bytes(buf: *mut u8) -> Vec<u8> {
        bytes_state(buf).data.clone()
    }

    #[test]
    fn ramfs_handle_roundtrip_modes_and_cursors() {
        ramfs_reset_for_test();
        unsafe {
            use super::super::io::{
                rnx_file_read_bytes, rnx_file_read_text, rnx_file_seek, rnx_file_tell,
                rnx_file_write_bytes, rnx_file_write_text,
            };
            assert!(fopen("/missing", 0).is_null());
            assert!(fopen("/missing", 3).is_null());
            let w = fopen("/f", 5);
            assert!(!w.is_null());
            assert_eq!(rnx_file_write_text(w, sptr("hello")), 5);
            assert_eq!(rnx_file_tell(w), 5);
            assert_eq!(rnx_file_write_text(w, sptr("")), 0);
            let buf = byte_buf(&[3u8, 4, 5]);
            assert_eq!(rnx_file_write_bytes(w, buf, 0, -1), 3);
            assert_eq!(rnx_file_tell(w), 8);
            assert_eq!(rnx_file_seek(w, 0), 0);
            let out = byte_buf(&[0u8; 8]);
            assert_eq!(rnx_file_read_bytes(w, out, 0, -1), -1);
            fclose(w);
            let r = fopen("/f", 0);
            assert!(!r.is_null());
            assert_eq!(stext(rnx_file_read_text(r)), "hello\u{3}\u{4}\u{5}");
            assert_eq!(rnx_file_tell(r), 8);
            assert_eq!(rnx_file_read_bytes(r, out, 0, -1), 0);
            assert_eq!(rnx_file_write_text(r, sptr("x")), -1);
            assert_eq!(rnx_file_seek(r, 2), 0);
            assert_eq!(rnx_file_read_bytes(r, out, 0, 3), 3);
            assert_eq!(&buf_bytes(out)[..3], b"llo");
            assert_eq!(rnx_file_tell(r), 5);
            fclose(r);
            assert_eq!(ramfs_get("/f").expect("file").data.len(), 8);
        }
        ramfs_reset_for_test();
    }

    #[test]
    fn ramfs_handle_append_ignores_cursor_and_seek_gap_zero_fills() {
        ramfs_reset_for_test();
        unsafe {
            use super::super::io::{rnx_file_read_text, rnx_file_seek, rnx_file_tell, rnx_file_write_text};
            assert!(ramfs_put_file("/f", b"abc"));
            let a = fopen("/f", 2);
            assert!(!a.is_null());
            assert_eq!(rnx_file_seek(a, 0), 0);
            assert_eq!(rnx_file_write_text(a, sptr("d")), 1);
            assert_eq!(rnx_file_tell(a), 4);
            fclose(a);
            let rw = fopen("/f", 3);
            assert_eq!(rnx_file_seek(rw, 6), 0);
            assert_eq!(rnx_file_tell(rw), 6);
            assert_eq!(rnx_file_write_text(rw, sptr("z")), 1);
            assert_eq!(rnx_file_tell(rw), 7);
            assert_eq!(rnx_file_seek(rw, 0), 0);
            let text = stext(rnx_file_read_text(rw));
            assert_eq!(text.as_bytes(), b"abcd\0\0z");
            assert_eq!(rnx_file_seek(rw, -1), -1);
            assert_eq!(rnx_file_tell(rw), 7);
            fclose(rw);
        }
        ramfs_reset_for_test();
    }

    #[test]
    fn ramfs_handle_truncate_and_create_new_modes() {
        ramfs_reset_for_test();
        unsafe {
            use super::super::io::rnx_file_write_text;
            assert!(ramfs_put_file("/f", b"abcdef"));
            assert!(fopen("/f", 4).is_null());
            let t = fopen("/f", 1);
            assert!(!t.is_null());
            assert_eq!(ramfs_get("/f").expect("file").data.len(), 0);
            assert_eq!(rnx_file_write_text(t, sptr("xy")), 2);
            fclose(t);
            let n = fopen("/g", 4);
            assert!(!n.is_null());
            fclose(n);
            assert_eq!(ramfs_get("/g").expect("file").data.len(), 0);
            let unknown = fopen("/f", 99);
            assert!(!unknown.is_null());
            fclose(unknown);
            let neg = fopen("/f", -7);
            assert!(!neg.is_null());
            fclose(neg);
        }
        ramfs_reset_for_test();
    }

    #[test]
    fn ramfs_handle_close_double_close_and_foreign_use_after_close() {
        ramfs_reset_for_test();
        unsafe {
            use super::super::io::{
                rnx_file_read_text, rnx_file_read_text_err, rnx_file_seek, rnx_file_tell,
                rnx_file_write_text,
            };
            assert!(ramfs_put_file("/f", b"data"));
            let h = fopen("/f", 3);
            assert!(!h.is_null());
            fclose(h);
            fclose(h);
            fclose(core::ptr::null_mut());
            assert_eq!(rnx_file_tell(h), -1);
            assert_eq!(rnx_file_seek(h, 0), -1);
            assert_eq!(rnx_file_write_text(h, sptr("x")), -1);
            assert_eq!(stext(rnx_file_read_text(h)), "");
            assert_eq!(stext(rnx_file_read_text_err(h)), "readText failed: handle not open for reading");
            assert_eq!(stext(rnx_file_read_text_err(core::ptr::null_mut())), "readText failed: closed handle");
            let foreign = 0x1234usize as *mut u8;
            assert_eq!(rnx_file_tell(foreign), -1);
            fclose(foreign);
            let w = fopen("/f", 5);
            assert_eq!(stext(rnx_file_read_text_err(w)), "readText failed: handle not open for reading");
            fclose(w);
        }
        ramfs_reset_for_test();
    }

    #[test]
    fn ramfs_two_handles_share_inode_and_unlink_while_open() {
        ramfs_reset_for_test();
        unsafe {
            use super::super::io::{rnx_file_read_text, rnx_file_seek, rnx_file_write_text};
            let a = fopen("/f", 5);
            let b = fopen("/f", 3);
            assert!(!a.is_null() && !b.is_null());
            assert_eq!(rnx_file_write_text(a, sptr("shared")), 6);
            assert_eq!(stext(rnx_file_read_text(b)), "shared");
            let removed = ramfs_remove("/f").expect("removed");
            assert_eq!(removed.data, b"shared".to_vec());
            assert_eq!(ramfs_get("/f"), None);
            assert_eq!(rnx_file_seek(b, 0), 0);
            assert_eq!(stext(rnx_file_read_text(b)), "shared");
            assert_eq!(rnx_file_write_text(a, sptr("!")), 1);
            fclose(a);
            fclose(b);
            assert_eq!(ramfs_used_bytes(), 1);
        }
        ramfs_reset_for_test();
    }

    #[test]
    fn ramfs_one_shot_text_and_bytes_modes() {
        ramfs_reset_for_test();
        unsafe {
            use super::super::io::{rnx_file_close, rnx_file_open};
            let _ = (rnx_file_close, rnx_file_open);
            assert_eq!(rnx_fs_write_text(sptr("/f"), sptr("hi"), 2), 2);
            assert_eq!(stext(rnx_fs_read_text(sptr("/f"))), "hi");
            assert_eq!(stext(rnx_fs_read_text_err(sptr("/f"))), "");
            assert_eq!(rnx_fs_write_text(sptr("/f"), sptr("!"), 3), 1);
            assert_eq!(stext(rnx_fs_read_text(sptr("/f"))), "hi!");
            assert_eq!(rnx_fs_write_text(sptr("/f"), sptr("X"), 1), 1);
            assert_eq!(stext(rnx_fs_read_text(sptr("/f"))), "Xi!");
            assert_eq!(rnx_fs_write_text(sptr("/f"), sptr("new"), 2), 3);
            assert_eq!(stext(rnx_fs_read_text(sptr("/f"))), "new");
            assert_eq!(rnx_fs_write_text(sptr("/f"), sptr("dup"), 0), -1);
            assert_eq!(stext(rnx_fs_read_text(sptr("/f"))), "new");
            let buf = byte_buf(&[9u8, 8, 7]);
            assert_eq!(rnx_fs_write_bytes(sptr("/b"), buf, 1), 3);
            let back = rnx_fs_read_bytes(sptr("/b"));
            assert!(!back.is_null());
            assert_eq!(buf_bytes(back), alloc::vec![9u8, 8, 7]);
            assert_eq!(stext(rnx_fs_read_bytes_err(sptr("/b"))), "");
            assert_eq!(rnx_fs_write_bytes(sptr("/b"), buf, 3), 3);
            assert_eq!(stext(rnx_fs_write_bytes_err(sptr("/b"), buf, 3)), "");
            let back2 = rnx_fs_read_bytes(sptr("/b"));
            assert_eq!(buf_bytes(back2), alloc::vec![9u8, 8, 7, 9, 8, 7]);
        }
        ramfs_reset_for_test();
    }

    #[test]
    fn ramfs_one_shot_error_texts_exact_and_no_double_append() {
        ramfs_reset_for_test();
        unsafe {
            assert_eq!(stext(rnx_fs_read_text(sptr("/missing.txt"))), "");
            assert_eq!(
                stext(rnx_fs_read_text_err(sptr("/missing.txt"))),
                "readText failed for `/missing.txt`: No such file or directory (os error 2)"
            );
            assert!(rnx_fs_read_bytes(sptr("/missing.txt")).is_null());
            assert_eq!(
                stext(rnx_fs_read_bytes_err(sptr("/missing.txt"))),
                "readBytes failed for `/missing.txt`: No such file or directory (os error 2)"
            );
            assert!(ramfs_put_dir("/d"));
            assert_eq!(
                stext(rnx_fs_read_text_err(sptr("/d"))),
                "readText failed for `/d`: Is a directory (os error 21)"
            );
            assert_eq!(rnx_fs_write_text(sptr("/d"), sptr("x"), 2), -1);
            assert_eq!(
                stext(rnx_fs_write_text_err(sptr("/d"), sptr("x"), 2)),
                "writeText failed for `/d`: Is a directory (os error 21)"
            );
            assert!(fopen("/d", 0).is_null());
            assert!(fopen("/d", 5).is_null());
            assert_eq!(
                stext(rnx_fs_read_text_err(sptr(""))),
                "readText failed for ``: No such file or directory (os error 2)"
            );
            let long = alloc::format!("/{}", "a".repeat(600));
            assert_eq!(
                stext(rnx_fs_read_text_err(sptr(&long))),
                alloc::format!("readText failed for `{long}`: File name too long (os error 36)")
            );
            assert_eq!(rnx_fs_write_text(sptr("/f"), sptr("a"), 3), 1);
            assert_eq!(stext(rnx_fs_write_text_err(sptr("/f"), sptr("a"), 3)), "");
            assert_eq!(stext(rnx_fs_read_text(sptr("/f"))), "a");
            assert_eq!(rnx_fs_write_text(sptr("/f"), sptr("b"), 0), -1);
            assert_eq!(
                stext(rnx_fs_write_text_err(sptr("/f"), sptr("b"), 0)),
                "writeText failed for `/f`: File exists (os error 17)"
            );
            assert_eq!(stext(rnx_fs_read_text(sptr("/f"))), "a");
            assert_eq!(rnx_fs_write_text(sptr("/nope/f"), sptr("x"), 2), -1);
            assert_eq!(
                stext(rnx_fs_write_text_err(sptr("/nope/f"), sptr("x"), 2)),
                "writeText failed for `/nope/f`: No such file or directory (os error 2)"
            );
        }
        ramfs_reset_for_test();
    }

    #[test]
    fn ramfs_buffer_want_bounds_matrix() {
        assert_eq!(ramfs_buffer_want(8, 0, -1), Some(8));
        assert_eq!(ramfs_buffer_want(8, 3, -1), Some(5));
        assert_eq!(ramfs_buffer_want(8, 8, -1), Some(0));
        assert_eq!(ramfs_buffer_want(8, 8, 0), Some(0));
        assert_eq!(ramfs_buffer_want(8, 0, 0), Some(0));
        assert_eq!(ramfs_buffer_want(8, -1, 1), None);
        assert_eq!(ramfs_buffer_want(8, 9, 0), None);
        assert_eq!(ramfs_buffer_want(8, 0, -2), None);
        assert_eq!(ramfs_buffer_want(8, 7, 2), None);
        assert_eq!(ramfs_buffer_want(8, 7, 1), Some(1));
    }

    #[test]
    fn ramfs_enospc_all_or_nothing_exact_text() {
        ramfs_reset_for_test();
        unsafe {
            use super::super::io::{rnx_file_seek, rnx_file_tell, rnx_file_write_text};
            assert_eq!(rnx_fs_write_text(sptr("/f"), sptr("abc"), 2), 3);
            // The host bump arena cannot hold a cap-sized Vec alongside the
            // test harness, so drive accounted usage to the cap directly;
            // the pre-check under test is the same one a real fill hits.
            RAMFS.with_mut(|store| {
                store.bytes_used = RAMFS_CAP_BYTES;
            });
            let h = fopen("/f", 3);
            assert!(!h.is_null());
            assert_eq!(rnx_file_write_text(h, sptr("A")), 1);
            assert_eq!(rnx_file_tell(h), 1);
            assert_eq!(rnx_file_seek(h, 1000), 0);
            assert_eq!(rnx_file_write_text(h, sptr("x")), -1);
            assert_eq!(rnx_file_tell(h), 1000);
            fclose(h);
            assert_eq!(ramfs_get("/f").expect("file").data, b"Abc".to_vec());
            assert_eq!(rnx_fs_write_text(sptr("/f"), sptr("x"), 3), -1);
            assert_eq!(
                stext(rnx_fs_write_text_err(sptr("/f"), sptr("x"), 3)),
                "writeText failed for `/f`: No space left on device (os error 28)"
            );
            assert_eq!(ramfs_get("/f").expect("file").data, b"Abc".to_vec());
            assert_eq!(rnx_fs_write_text(sptr("/g"), sptr("x"), 2), -1);
            assert_eq!(
                stext(rnx_fs_write_text_err(sptr("/g"), sptr("x"), 2)),
                "writeText failed for `/g`: No space left on device (os error 28)"
            );
            assert_eq!(ramfs_get("/g"), None);
        }
        ramfs_reset_for_test();
    }

    #[test]
    fn ramfs_store_keys_iterate_sorted() {
        ramfs_reset_for_test();
        assert!(ramfs_put_file("/b", b""));
        assert!(ramfs_put_dir("/a"));
        assert!(ramfs_put_file("/a/x", b"z"));
        let keys: Vec<String> = RAMFS.with(|store| store.map.keys().cloned().collect());
        assert_eq!(
            keys,
            alloc::vec!["/".to_string(), "/a".to_string(), "/a/x".to_string(), "/b".to_string()]
        );
        ramfs_reset_for_test();
    }

    fn arr_i64(ptr: *mut u8) -> Vec<i64> {
        use crate::collections::{rnx_array_get, rnx_array_len};
        if ptr.is_null() {
            return Vec::new();
        }
        let n = unsafe { rnx_array_len(ptr) };
        (0..n).map(|i| unsafe { rnx_array_get(ptr, i, 8) } as i64).collect()
    }

    fn arr_str(ptr: *mut u8) -> Vec<String> {
        use crate::collections::{rnx_array_get, rnx_array_len};
        if ptr.is_null() {
            return Vec::new();
        }
        let n = unsafe { rnx_array_len(ptr) };
        (0..n).map(|i| stext(unsafe { rnx_array_get(ptr, i, 8) } as *mut u8)).collect()
    }

    #[test]
    fn ramfs_stat_fields_mode_and_missing() {
        ramfs_reset_for_test();
        unsafe {
            assert!(ramfs_put_file("/f.txt", b"hello"));
            assert!(ramfs_put_dir("/d"));
            assert_eq!(
                arr_i64(rnx_fs_stat(sptr("/f.txt"))),
                alloc::vec![5, 1, 0, 0, 0, RAMFS_FILE_MODE as i64]
            );
            assert_eq!(
                arr_i64(rnx_fs_stat(sptr("/d"))),
                alloc::vec![0, 0, 1, 0, 0, RAMFS_DIR_MODE as i64]
            );
            assert_eq!(arr_i64(rnx_fs_stat(sptr("/missing"))), alloc::vec![0; 6]);
            assert_eq!(stext(rnx_fs_stat_err(sptr("/f.txt"))), "");
            assert_eq!(
                stext(rnx_fs_stat_err(sptr("/missing"))),
                "stat failed for `/missing`: No such file or directory (os error 2)"
            );
            assert_eq!(
                stext(rnx_fs_stat_err(sptr(""))),
                "stat failed for ``: No such file or directory (os error 2)"
            );
            assert_eq!(
                stext(rnx_fs_stat_err(sptr("/f.txt/x"))),
                "stat failed for `/f.txt/x`: Not a directory (os error 20)"
            );
            assert_eq!(stext(rnx_fs_chmod_err(sptr("/f.txt"), 0o600)), "");
            assert_eq!(arr_i64(rnx_fs_stat(sptr("/f.txt")))[5], 0o600);
            assert_eq!(
                stext(rnx_fs_chmod_err(sptr("/missing"), 0o600)),
                "chmod failed for `/missing`: No such file or directory (os error 2)"
            );
        }
        ramfs_reset_for_test();
    }

    #[test]
    fn ramfs_exists_is_file_is_dir_matrix() {
        ramfs_reset_for_test();
        unsafe {
            assert!(ramfs_put_file("/f", b"x"));
            assert!(ramfs_put_dir("/d"));
            for (path, e, f, d) in [
                ("/f", true, true, false),
                ("/d", true, false, true),
                ("/", true, false, true),
                ("/missing", false, false, false),
                ("", false, false, false),
                ("/f/x", false, false, false),
                ("/nope/x", false, false, false),
            ] {
                assert_eq!(rnx_fs_exists(sptr(path)), e, "exists {path}");
                assert_eq!(rnx_fs_is_file(sptr(path)), f, "is_file {path}");
                assert_eq!(rnx_fs_is_dir(sptr(path)), d, "is_dir {path}");
            }
        }
        ramfs_reset_for_test();
    }

    #[test]
    fn ramfs_mkdir_single_and_recursive_rules() {
        ramfs_reset_for_test();
        unsafe {
            assert_eq!(stext(rnx_fs_mkdir_err(sptr("/a"), 0)), "");
            assert!(rnx_fs_is_dir(sptr("/a")));
            assert_eq!(
                stext(rnx_fs_mkdir_err(sptr("/a"), 0)),
                "mkdir failed for `/a`: File exists (os error 17)"
            );
            assert_eq!(
                stext(rnx_fs_mkdir_err(sptr("/x/y/z"), 0)),
                "mkdir failed for `/x/y/z`: No such file or directory (os error 2)"
            );
            assert_eq!(stext(rnx_fs_mkdir_err(sptr("/x/y/z"), 1)), "");
            assert!(rnx_fs_is_dir(sptr("/x/y/z")));
            assert_eq!(stext(rnx_fs_mkdir_err(sptr("/x/y/z"), 1)), "");
            assert_eq!(stext(rnx_fs_mkdir_err(sptr("/"), 1)), "");
            assert_eq!(
                stext(rnx_fs_mkdir_err(sptr("/"), 0)),
                "mkdir failed for `/`: File exists (os error 17)"
            );
            assert!(ramfs_put_file("/f", b"x"));
            assert_eq!(
                stext(rnx_fs_mkdir_err(sptr("/f/sub"), 0)),
                "mkdir failed for `/f/sub`: Not a directory (os error 20)"
            );
            assert_eq!(
                stext(rnx_fs_mkdir_err(sptr("/f/sub"), 1)),
                "mkdir failed for `/f/sub`: Not a directory (os error 20)"
            );
            assert_eq!(
                stext(rnx_fs_mkdir_err(sptr("/f"), 1)),
                "mkdir failed for `/f`: File exists (os error 17)"
            );
        }
        ramfs_reset_for_test();
    }

    #[test]
    fn ramfs_remove_and_remove_all_rules() {
        ramfs_reset_for_test();
        unsafe {
            assert!(ramfs_put_file("/f", b"x"));
            assert!(rnx_fs_remove(sptr("/f")));
            assert!(!rnx_fs_exists(sptr("/f")));
            assert!(!rnx_fs_remove(sptr("/gone")));
            assert_eq!(stext(rnx_fs_remove_err(sptr("/gone"))), "");
            assert!(!rnx_fs_remove(sptr("")));
            assert_eq!(stext(rnx_fs_mkdir_err(sptr("/full/sub"), 1)), "");
            assert!(ramfs_put_file("/full/sub/x", b"x"));
            assert!(!rnx_fs_remove(sptr("/full")));
            assert_eq!(
                stext(rnx_fs_remove_err(sptr("/full"))),
                "remove failed for `/full`: Directory not empty (os error 39)"
            );
            assert!(rnx_fs_exists(sptr("/full/sub/x")));
            assert!(!rnx_fs_remove(sptr("/")));
            assert_eq!(
                stext(rnx_fs_remove_err(sptr("/"))),
                "remove failed for `/`: Device or resource busy (os error 16)"
            );
            assert!(rnx_fs_remove_all(sptr("/full")));
            assert!(!rnx_fs_exists(sptr("/full")));
            assert!(!rnx_fs_remove_all(sptr("/gone")));
            assert_eq!(stext(rnx_fs_remove_all_err(sptr("/gone"))), "");
            assert!(!rnx_fs_remove_all(sptr("/")));
            assert_eq!(
                stext(rnx_fs_remove_all_err(sptr("/"))),
                "removeAll failed for `/`: Device or resource busy (os error 16)"
            );
            assert!(rnx_fs_is_dir(sptr("/")));
            assert!(ramfs_put_file("/af", b"x"));
            assert!(!rnx_fs_remove(sptr("/af/x")));
            assert_eq!(
                stext(rnx_fs_remove_err(sptr("/af/x"))),
                "remove failed for `/af/x`: Not a directory (os error 20)"
            );
            assert_eq!(stext(rnx_fs_mkdir_err(sptr("/tree/a/b"), 1)), "");
            assert!(ramfs_put_file("/tree/a/b/deep", b"x"));
            assert!(ramfs_put_file("/tree/top", b"x"));
            assert!(rnx_fs_remove_all(sptr("/tree")));
            assert!(!rnx_fs_exists(sptr("/tree")));
            assert!(rnx_fs_exists(sptr("/af")));
        }
        ramfs_reset_for_test();
    }

    #[test]
    fn ramfs_rename_matrix() {
        ramfs_reset_for_test();
        unsafe {
            assert!(ramfs_put_file("/src.txt", b"payload"));
            assert_eq!(stext(rnx_fs_rename_err(sptr("/src.txt"), sptr("/dst.txt"))), "");
            assert!(!rnx_fs_exists(sptr("/src.txt")));
            assert_eq!(ramfs_get("/dst.txt").expect("dst").data, b"payload".to_vec());
            assert!(ramfs_put_file("/other.txt", b"keep"));
            assert_eq!(stext(rnx_fs_rename_err(sptr("/dst.txt"), sptr("/other.txt"))), "");
            assert_eq!(ramfs_get("/other.txt").expect("other").data, b"payload".to_vec());
            assert_eq!(stext(rnx_fs_mkdir_err(sptr("/dir/sub"), 1)), "");
            assert!(ramfs_put_file("/dir/sub/x", b"x"));
            assert_eq!(
                stext(rnx_fs_rename_err(sptr("/other.txt"), sptr("/dir"))),
                "rename failed from `/other.txt` to `/dir`: Is a directory (os error 21)"
            );
            assert_eq!(
                stext(rnx_fs_rename_err(sptr("/dir"), sptr("/other.txt"))),
                "rename failed from `/dir` to `/other.txt`: Not a directory (os error 20)"
            );
            assert_eq!(stext(rnx_fs_mkdir_err(sptr("/empty"), 0)), "");
            assert_eq!(stext(rnx_fs_rename_err(sptr("/dir"), sptr("/empty"))), "");
            assert!(rnx_fs_is_dir(sptr("/empty/sub")));
            assert_eq!(ramfs_get("/empty/sub/x").expect("moved").data, b"x".to_vec());
            assert_eq!(stext(rnx_fs_mkdir_err(sptr("/full"), 0)), "");
            assert!(ramfs_put_file("/full/y", b"y"));
            assert_eq!(
                stext(rnx_fs_rename_err(sptr("/empty"), sptr("/full"))),
                "rename failed from `/empty` to `/full`: Directory not empty (os error 39)"
            );
            assert_eq!(
                stext(rnx_fs_rename_err(sptr("/empty"), sptr("/empty/sub/inner"))),
                "rename failed from `/empty` to `/empty/sub/inner`: Invalid argument (os error 22)"
            );
            assert_eq!(
                stext(rnx_fs_rename_err(sptr("/missing"), sptr("/z"))),
                "rename failed from `/missing` to `/z`: No such file or directory (os error 2)"
            );
            assert_eq!(
                stext(rnx_fs_rename_err(sptr("/other.txt"), sptr("/nope/z"))),
                "rename failed from `/other.txt` to `/nope/z`: No such file or directory (os error 2)"
            );
            assert_eq!(stext(rnx_fs_rename_err(sptr("/other.txt"), sptr("/other.txt"))), "");
            assert_eq!(stext(rnx_fs_mkdir_err(sptr("/cross"), 0)), "");
            assert_eq!(stext(rnx_fs_rename_err(sptr("/other.txt"), sptr("/cross/moved.txt"))), "");
            assert_eq!(ramfs_get("/cross/moved.txt").expect("cross").data, b"payload".to_vec());
        }
        ramfs_reset_for_test();
    }

    #[test]
    fn ramfs_rename_onto_open_file_keeps_both_inodes() {
        ramfs_reset_for_test();
        unsafe {
            use super::super::io::{rnx_file_read_text, rnx_file_seek, rnx_file_write_text};
            assert!(ramfs_put_file("/a", b"AAA"));
            assert!(ramfs_put_file("/b", b"BBB"));
            let ha = fopen("/a", 3);
            let hb = fopen("/b", 3);
            assert!(!ha.is_null() && !hb.is_null());
            assert_eq!(stext(rnx_fs_rename_err(sptr("/a"), sptr("/b"))), "");
            assert_eq!(ramfs_get("/b").expect("b").data, b"AAA".to_vec());
            assert_eq!(rnx_file_write_text(ha, sptr("!")), 1);
            assert_eq!(ramfs_get("/b").expect("b").data, b"!AA".to_vec());
            assert_eq!(rnx_file_seek(hb, 0), 0);
            assert_eq!(stext(rnx_file_read_text(hb)), "BBB");
            fclose(ha);
            fclose(hb);
        }
        ramfs_reset_for_test();
    }

    #[test]
    fn ramfs_copy_move_truncate_chmod_fsync_rules() {
        ramfs_reset_for_test();
        unsafe {
            assert!(ramfs_put_file("/src", b"payload"));
            assert_eq!(stext(rnx_fs_chmod_err(sptr("/src"), 0o600)), "");
            assert_eq!(stext(rnx_fs_copy_err(sptr("/src"), sptr("/dst"), 0)), "");
            assert_eq!(ramfs_get("/dst").expect("dst").data, b"payload".to_vec());
            assert_eq!(ramfs_get("/dst").expect("dst").mode, 0o600);
            assert!(ramfs_put_file("/dst", b"keep"));
            assert_eq!(stext(rnx_fs_copy_err(sptr("/src"), sptr("/dst"), 1)), "");
            assert_eq!(ramfs_get("/dst").expect("dst").data, b"keep".to_vec());
            assert_eq!(stext(rnx_fs_copy_err(sptr("/src"), sptr("/dst"), 0)), "");
            assert_eq!(ramfs_get("/dst").expect("dst").data, b"payload".to_vec());
            assert_eq!(
                stext(rnx_fs_copy_err(sptr("/missing"), sptr("/dst"), 0)),
                "copy failed from `/missing` to `/dst`: No such file or directory (os error 2)"
            );
            assert_eq!(stext(rnx_fs_mkdir_err(sptr("/cdir"), 0)), "");
            assert_eq!(
                stext(rnx_fs_copy_err(sptr("/cdir"), sptr("/dst"), 0)),
                "copy failed from `/cdir` to `/dst`: the source path is neither a regular file nor a symlink to a regular file"
            );
            assert_eq!(
                stext(rnx_fs_copy_err(sptr("/src"), sptr("/cdir"), 0)),
                "copy failed from `/src` to `/cdir`: Is a directory (os error 21)"
            );
            assert_eq!(stext(rnx_fs_move_err(sptr("/dst"), sptr("/moved")), ), "");
            assert!(!rnx_fs_exists(sptr("/dst")));
            assert_eq!(
                stext(rnx_fs_move_err(sptr("/missing"), sptr("/moved"))),
                "move failed from `/missing` to `/moved`: No such file or directory (os error 2)"
            );
            assert_eq!(
                stext(rnx_fs_move_err(sptr("/src"), sptr("/cdir"))),
                "move failed from `/src` to `/cdir`: Is a directory (os error 21)"
            );
            assert_eq!(stext(rnx_fs_move_err(sptr("/cdir"), sptr("/moved-dir"))), "");
            assert!(rnx_fs_is_dir(sptr("/moved-dir")));
            assert_eq!(stext(rnx_fs_truncate_err(sptr("/moved"), 4)), "");
            assert_eq!(ramfs_get("/moved").expect("moved").data, b"payl".to_vec());
            assert_eq!(stext(rnx_fs_truncate_err(sptr("/moved"), 6)), "");
            assert_eq!(ramfs_get("/moved").expect("moved").data, b"payl\0\0".to_vec());
            assert_eq!(
                stext(rnx_fs_truncate_err(sptr("/moved"), -1)),
                "truncate failed for `/moved`: negative length -1"
            );
            assert_eq!(
                stext(rnx_fs_truncate_err(sptr("/missing"), 0)),
                "truncate failed for `/missing`: No such file or directory (os error 2)"
            );
            assert_eq!(
                stext(rnx_fs_truncate_err(sptr("/moved-dir"), 0)),
                "truncate failed for `/moved-dir`: Is a directory (os error 21)"
            );
            assert_eq!(stext(rnx_fs_fsync_err(sptr("/moved"), )), "");
            assert_eq!(stext(rnx_fs_fsync_err(sptr("/moved-dir"))), "");
            assert_eq!(
                stext(rnx_fs_fsync_err(sptr("/missing"))),
                "fsync failed for `/missing`: No such file or directory (os error 2)"
            );
        }
        ramfs_reset_for_test();
    }

    #[test]
    fn ramfs_read_dir_sorted_names() {
        ramfs_reset_for_test();
        unsafe {
            assert_eq!(stext(rnx_fs_mkdir_err(sptr("/ls/sub"), 1)), "");
            assert!(ramfs_put_file("/ls/b.txt", b""));
            assert!(ramfs_put_file("/ls/a.txt", b""));
            assert!(ramfs_put_file("/ls/sub/deep", b""));
            assert_eq!(
                arr_str(rnx_fs_read_dir(sptr("/ls"))),
                alloc::vec!["a.txt".to_string(), "b.txt".to_string(), "sub".to_string()]
            );
            assert_eq!(stext(rnx_fs_read_dir_err(sptr("/ls"))), "");
            assert_eq!(
                arr_str(rnx_fs_read_dir(sptr("/"))),
                alloc::vec!["ls".to_string()]
            );
            assert_eq!(
                stext(rnx_fs_read_dir_err(sptr("/missing"))),
                "readDir failed for `/missing`: No such file or directory (os error 2)"
            );
            assert_eq!(arr_str(rnx_fs_read_dir(sptr("/missing"))), alloc::vec![] as Vec<String>);
            assert_eq!(
                stext(rnx_fs_read_dir_err(sptr("/ls/a.txt"))),
                "readDir failed for `/ls/a.txt`: Not a directory (os error 20)"
            );
        }
        ramfs_reset_for_test();
    }

    #[test]
    fn ramfs_glob_star_question_starstar_and_literal() {
        ramfs_reset_for_test();
        unsafe {
            assert_eq!(stext(rnx_fs_mkdir_err(sptr("/g/sub/deep"), 1)), "");
            assert!(ramfs_put_file("/g/b.rnx", b""));
            assert!(ramfs_put_file("/g/a.rnx", b""));
            assert!(ramfs_put_file("/g/skip.txt", b""));
            assert!(ramfs_put_file("/g/sub/c.rnx", b""));
            assert!(ramfs_put_file("/g/sub/deep/d.rnx", b""));
            assert_eq!(
                arr_str(rnx_fs_glob(sptr("/g/*.rnx"))),
                alloc::vec!["/g/a.rnx".to_string(), "/g/b.rnx".to_string()]
            );
            assert_eq!(stext(rnx_fs_glob_err(sptr("/g/*.rnx"))), "");
            assert_eq!(
                arr_str(rnx_fs_glob(sptr("/g/?.rnx"))),
                alloc::vec!["/g/a.rnx".to_string(), "/g/b.rnx".to_string()]
            );
            assert_eq!(
                arr_str(rnx_fs_glob(sptr("/g/**/*.rnx"))),
                alloc::vec![
                    "/g/a.rnx".to_string(),
                    "/g/b.rnx".to_string(),
                    "/g/sub/c.rnx".to_string(),
                    "/g/sub/deep/d.rnx".to_string()
                ]
            );
            assert_eq!(
                arr_str(rnx_fs_glob(sptr("/g/a.rnx"))),
                alloc::vec!["/g/a.rnx".to_string()]
            );
            assert_eq!(arr_str(rnx_fs_glob(sptr("/g/nope.rnx"))), alloc::vec![] as Vec<String>);
            assert_eq!(arr_str(rnx_fs_glob(sptr("/g/*.md"))), alloc::vec![] as Vec<String>);
            assert_eq!(arr_str(rnx_fs_glob(sptr("/missing/*.rnx"))), alloc::vec![] as Vec<String>);
            assert_eq!(
                stext(rnx_fs_glob_err(sptr(""))),
                "glob pattern must not be empty"
            );
            assert_eq!(arr_str(rnx_fs_glob(sptr(""))), alloc::vec![] as Vec<String>);
            assert_eq!(
                stext(rnx_fs_glob_err(sptr("/g/a.rnx/*.rnx"))),
                "glob failed for `/g/a.rnx`: Not a directory (os error 20)"
            );
            assert_eq!(
                arr_str(rnx_fs_glob(sptr("g/*.rnx"))),
                alloc::vec!["g/a.rnx".to_string(), "g/b.rnx".to_string()]
            );
        }
        ramfs_reset_for_test();
    }

    #[test]
    fn ramfs_canonicalize_lexical_existence_and_root_relative() {
        ramfs_reset_for_test();
        unsafe {
            assert!(ramfs_put_file("/b.txt", b"x"));
            assert_eq!(stext(rnx_fs_canonicalize(sptr("/b.txt"))), "/b.txt");
            assert_eq!(stext(rnx_fs_canonicalize(sptr("/a/../b.txt"))), "/b.txt");
            assert_eq!(stext(rnx_fs_canonicalize(sptr("b.txt"))), "/b.txt");
            assert_eq!(stext(rnx_fs_canonicalize(sptr("/"))), "/");
            assert_eq!(stext(rnx_fs_canonicalize_err(sptr("/b.txt"))), "");
            assert_eq!(stext(rnx_fs_canonicalize(sptr("/missing"))), "");
            assert_eq!(
                stext(rnx_fs_canonicalize_err(sptr("/missing"))),
                "canonicalize failed for `/missing`: No such file or directory (os error 2)"
            );
            assert_eq!(
                stext(rnx_fs_canonicalize_err(sptr(""))),
                "canonicalize failed for ``: No such file or directory (os error 2)"
            );
            assert_eq!(
                stext(rnx_fs_canonicalize_err(sptr("/b.txt/x"))),
                "canonicalize failed for `/b.txt/x`: Not a directory (os error 20)"
            );
        }
        ramfs_reset_for_test();
    }

    #[test]
    fn ramfs_symlink_deferred_errors() {
        ramfs_reset_for_test();
        unsafe {
            assert!(ramfs_put_file("/f", b"x"));
            assert_eq!(
                stext(rnx_fs_symlink_err(sptr("/f"), sptr("/link"))),
                "symlink is not supported on this target"
            );
            assert!(!rnx_fs_exists(sptr("/link")));
            assert_eq!(stext(rnx_fs_read_link(sptr("/f"))), "");
            assert_eq!(
                stext(rnx_fs_read_link_err(sptr("/f"))),
                "readLink failed for `/f`: Invalid argument (os error 22)"
            );
            assert_eq!(
                stext(rnx_fs_read_link_err(sptr("/missing"))),
                "readLink failed for `/missing`: No such file or directory (os error 2)"
            );
            assert_eq!(arr_i64(rnx_fs_stat(sptr("/f")))[3], 0);
        }
        ramfs_reset_for_test();
    }
}
}

#[allow(unused)]
pub mod net {
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_net_connect_start(host: *const u8, port: i64) -> i64 { -1 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_net_take_error(handle: i64) -> i64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_net_connect_wait(handle: i64) -> i64 { -1 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_net_recv_or_wait(handle: i64, max: i64) -> i64 { -1 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_net_send_or_wait(handle: i64, byte: i64) -> i64 { -1 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_net_recv_get(handle: i64, idx: i64) -> i64 { -1 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_net_send_buf(handle: i64, arr: *const u8) -> i64 { -1 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_net_recv_array(handle: i64, n: i64) -> *mut u8 { core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_net_error_text(handle: i64) -> *mut u8 { core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_net_close(handle: i64) -> i64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_dns_lookup_start(host: *const u8) -> i64 { -1 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_dns_lookup_wait(slot: i64) -> i64 { -1 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_dns_lookup_get(slot: i64) -> *mut u8 { core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_dns_lookup_error(slot: i64) -> *mut u8 { core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_net_listener_bind(host: *const u8, port: i64) -> i64 { -1 }

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_net_listener_bind_reuseport(host: *const u8, port: i64) -> i64 { -1 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_net_listener_port(handle: i64) -> i64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_net_listener_accept_start(handle: i64) -> i64 { -1 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_net_listener_accept_wait(slot: i64) -> i64 { -1 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_net_listener_close(handle: i64) -> i64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_tls_connect_start(tcp_handle: i64, domain: *const u8) -> i64 { -1 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_tls_handshake_start(handle: i64) -> i64 { -1 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_tls_handshake_wait(slot: i64) -> i64 { -1 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_tls_recv_or_wait(handle: i64, max: i64) -> i64 { -1 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_tls_send_or_wait(handle: i64, byte: i64) -> i64 { -1 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_tls_recv_get(handle: i64, idx: i64) -> i64 { -1 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_tls_error_text(handle: i64) -> *mut u8 { core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_tls_close(handle: i64) -> i64 { 0 }
}

#[allow(unused)]
pub mod math {
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_black_box_i64(v: i64) -> i64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_math_sqrt(bits: u64) -> u64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_math_sin(bits: u64) -> u64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_math_cos(bits: u64) -> u64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_math_tan(bits: u64) -> u64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_math_atan2(y_bits: u64, x_bits: u64) -> u64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_math_pow(base_bits: u64, exp_bits: u64) -> u64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_math_floor(bits: u64) -> u64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_math_ceil(bits: u64) -> u64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_math_round(bits: u64) -> u64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_math_log(bits: u64) -> u64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_float_nan() -> u64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_float_to_bits(bits: u64) -> u64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_float32_to_bits(v: f32) -> i64 { v.to_bits() as i64 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_float32_from_bits(bits: i64) -> f32 {
    f32::from_bits(bits as u32)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_float_from_bits(bits: u64) -> u64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_float_fma(a_bits: u64, b_bits: u64, c_bits: u64) -> u64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_crypto_random_u64() -> u64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_prng_seed(state_out: *mut u8, seed: u64) {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_prng_next(state_inout: *mut u8) -> u64 { 0 }
}

#[allow(unused)]
pub mod regex {
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_regex_compile(source: *const u8, flags: i64, size_limit: i64, dfa_size_limit: i64, nest_limit: i64) -> i64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_regex_error() -> *mut u8 { core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_regex_fail(message: *const u8) {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_regex_free(id: i64) {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_regex_escape(text: *const u8) -> *mut u8 { core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_regex_is_match(id: i64, text: *const u8) -> bool { false }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_regex_capture_count(id: i64) -> i64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_regex_group_names(id: i64) -> *mut u8 { core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_regex_group_index(id: i64, name: *const u8) -> i64 { 0 }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_regex_captures_spans(id: i64, text: *const u8, from_char: i64) -> *mut u8 { core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_regex_capture_texts(id: i64, text: *const u8, from_char: i64) -> *mut u8 { core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_regex_replace(id: i64, text: *const u8, replacement: *const u8, limit: i64) -> *mut u8 { core::ptr::null_mut() }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_regex_split(id: i64, text: *const u8, limit: i64) -> *mut u8 { core::ptr::null_mut() }
}

#[allow(unused)]
pub mod export {
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_ensure_init() {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_export_push(buf: *mut u8) {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_export_pop() {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_export_clear() {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_export_drain() -> bool { false }
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rnx_last_error() -> *const u8 { core::ptr::null() }
pub(crate) fn export_depth() -> usize { 0 }
pub(crate) fn export_trap(_msg: alloc::string::String) -> ! { loop {} }

}

#[allow(unused)]
pub mod dev {
#[unsafe(no_mangle)]
pub extern "C" fn rnx_dev_tick() -> i64 { 0 }
}

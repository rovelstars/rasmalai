//! WASI preview 1 process surface for `wasm32-unknown-wasi`.
//!
//! The module imports from `wasi_snapshot_preview1`: `fd_write` renders
//! console bytes, `proc_exit` ends the process with a status,
//! `clock_time_get` reads the monotonic clock, `random_get` fills entropy
//! buffers, and `poll_oneoff` sleeps on a relative clock subscription.
//! The target is built for
//! `wasm32-unknown-unknown` with these imports declared by hand, because
//! the `wasm32-wasip2` standard library emits preview 2 component imports
//! that a preview 1 host such as Node's `node:wasi` cannot satisfy.

const FD_STDOUT: i32 = 1;
const FD_STDERR: i32 = 2;

#[repr(C)]
struct Iovec {
    ptr: u32,
    len: u32,
}

#[repr(C)]
struct SubscriptionClock {
    id: u32,
    timeout: u64,
    precision: u64,
    flags: u16,
}

#[repr(C)]
struct Subscription {
    userdata: u64,
    tag: u8,
    clock: SubscriptionClock,
}

#[repr(C)]
struct Event {
    userdata: u64,
    error: u16,
    tag: u8,
    fd_readwrite: [u8; 16],
}

#[repr(C)]
pub struct Filestat {
    pub dev: u64,
    pub ino: u64,
    pub filetype: u8,
    pub nlink: u64,
    pub size: u64,
    pub atim: u64,
    pub mtim: u64,
    pub ctim: u64,
}

#[repr(C)]
struct Prestat {
    tag: u8,
    dir_len: u32,
}

#[repr(C)]
struct Fdstat {
    filetype: u8,
    flags: u16,
    rights_base: u64,
    rights_inheriting: u64,
}

#[link(wasm_import_module = "wasi_snapshot_preview1")]
unsafe extern "C" {
    fn fd_write(fd: i32, iovs: *const Iovec, iovs_len: i32, nwritten: *mut u32) -> i32;
    fn proc_exit(code: i32) -> !;
    fn clock_time_get(clock_id: i32, precision: u64, result: *mut u64) -> i32;
    fn random_get(buf: *mut u8, len: usize) -> i32;
    fn poll_oneoff(
        in_subs: *const Subscription,
        out_events: *mut Event,
        nsubscriptions: u32,
        nevents: *mut u32,
    ) -> i32;
    fn fd_read(fd: i32, iovs: *mut Iovec, iovs_len: i32, nread: *mut u32) -> i32;
    fn fd_close(fd: i32) -> i32;
    fn fd_seek(fd: i32, offset: i64, whence: i32, newoffset: *mut u64) -> i32;
    fn fd_tell(fd: i32, ret: *mut u64) -> i32;
    fn fd_filestat_set_size(fd: i32, size: u64) -> i32;
    fn fd_sync(fd: i32) -> i32;
    fn fd_prestat_get(fd: i32, buf: *mut Prestat) -> i32;
    fn fd_fdstat_get(fd: i32, buf: *mut Fdstat) -> i32;
    fn fd_readdir(
        fd: i32,
        buf: *mut u8,
        buf_len: u32,
        cookie: u64,
        nread: *mut u32,
    ) -> i32;
    fn path_open(
        fd: i32,
        dirflags: u32,
        path: *const u8,
        path_len: u32,
        oflags: u16,
        rights_base: u64,
        rights_inheriting: u64,
        fdflags: u16,
        opened: *mut i32,
    ) -> i32;
    fn path_filestat_get(
        fd: i32,
        flags: u32,
        path: *const u8,
        path_len: u32,
        buf: *mut Filestat,
    ) -> i32;
    fn path_create_directory(fd: i32, path: *const u8, path_len: u32) -> i32;
    fn path_remove_directory(fd: i32, path: *const u8, path_len: u32) -> i32;
    fn path_unlink_file(fd: i32, path: *const u8, path_len: u32) -> i32;
    fn path_rename(
        fd: i32,
        old_path: *const u8,
        old_len: u32,
        new_fd: i32,
        new_path: *const u8,
        new_len: u32,
    ) -> i32;
    fn path_symlink(
        old_path: *const u8,
        old_len: u32,
        fd: i32,
        new_path: *const u8,
        new_len: u32,
    ) -> i32;
    fn path_readlink(
        fd: i32,
        path: *const u8,
        path_len: u32,
        buf: *mut u8,
        buf_len: u32,
        nread: *mut u32,
    ) -> i32;
    fn environ_sizes_get(count: *mut u32, size: *mut u32) -> i32;
    fn environ_get(environ: *mut *mut u8, buf: *mut u8) -> i32;
}

pub const ERRNO_SUCCESS: i32 = 0;
pub const ERRNO_EXIST: i32 = 20;
pub const ERRNO_NOENT: i32 = 44;
pub const FILETYPE_CHARACTER_DEVICE: u8 = 2;
pub const FILETYPE_DIRECTORY: u8 = 3;
pub const FILETYPE_REGULAR_FILE: u8 = 4;
pub const FILETYPE_SYMBOLIC_LINK: u8 = 7;
pub const WHENCE_SET: i32 = 0;
pub const LOOKUPFLAGS_SYMLINK_FOLLOW: u32 = 1 << 0;
pub const OFLAGS_CREAT: u16 = 1 << 0;
pub const OFLAGS_DIRECTORY: u16 = 1 << 1;
pub const OFLAGS_EXCL: u16 = 1 << 2;
pub const OFLAGS_TRUNC: u16 = 1 << 3;
pub const FDFLAGS_APPEND: u16 = 1 << 0;
pub const RIGHTS_ALL: u64 = (1 << 30) - 1;

pub fn errno_text(errno: i32) -> &'static str {
    match errno {
        1 => "Argument list too long",
        2 => "Permission denied",
        6 => "Resource temporarily unavailable",
        8 => "Bad file descriptor",
        20 => "File exists",
        21 => "Bad address",
        22 => "File too large",
        28 => "Invalid argument",
        29 => "Input/output error",
        31 => "Is a directory",
        32 => "Too many levels of symbolic links",
        33 => "Too many open files",
        37 => "File name too long",
        44 => "No such file or directory",
        48 => "Not enough space",
        51 => "No space left on device",
        52 => "Function not supported",
        54 => "Not a directory",
        55 => "Directory not empty",
        58 => "Not supported",
        63 => "Operation not permitted",
        64 => "Broken pipe",
        68 => "Result too large",
        69 => "Read-only file system",
        70 => "Invalid seek",
        75 => "Cross-device link",
        76 => "Capabilities insufficient",
        _ => "Unknown I/O error",
    }
}

static mut PREOPEN_CACHED: i32 = -2;

pub fn preopen_fd() -> Option<i32> {
    let cached = unsafe { core::ptr::addr_of!(PREOPEN_CACHED).read() };
    if cached != -2 {
        return if cached < 0 { None } else { Some(cached) };
    }
    let mut found = -1;
    let mut fd = 3;
    while fd < 1024 {
        let mut prestat = Prestat { tag: 0, dir_len: 0 };
        if unsafe { fd_prestat_get(fd, &mut prestat) } != ERRNO_SUCCESS {
            break;
        }
        if prestat.tag == 0 && found < 0 {
            found = fd;
        }
        fd += 1;
    }
    unsafe {
        core::ptr::addr_of_mut!(PREOPEN_CACHED).write(found);
    }
    if found < 0 { None } else { Some(found) }
}

fn open_rights(dirfd: i32) -> u64 {
    static mut CACHED: u64 = u64::MAX;
    let cached = unsafe { core::ptr::addr_of!(CACHED).read() };
    if cached != u64::MAX {
        return cached;
    }
    let mut stat = Fdstat {
        filetype: 0,
        flags: 0,
        rights_base: 0,
        rights_inheriting: 0,
    };
    let rights = if unsafe { fd_fdstat_get(dirfd, &mut stat) } == ERRNO_SUCCESS
        && stat.rights_inheriting != 0
    {
        RIGHTS_ALL & stat.rights_inheriting
    } else {
        RIGHTS_ALL & !((1 << 28) | (1 << 29))
    };
    unsafe {
        core::ptr::addr_of_mut!(CACHED).write(rights);
    }
    rights
}

// Preview1 paths resolve relative to the preopen dirfd and hosts reject a
// leading slash (Node answers ENOTCAPABLE), while canonicalize emits the
// preopen-absolute leading-slash form and hosted paths may carry one or
// more. Strip every leading slash here, at the syscall boundary only:
// lib.rs checks and error texts keep the caller's original string, and a
// symlink target is link content rather than a lookup, so it stays verbatim.
fn sandbox_path(path: &[u8]) -> &[u8] {
    let mut i = 0usize;
    while i < path.len() && path[i] == b'/' {
        i += 1;
    }
    if i == 0 {
        path
    } else if i == path.len() {
        b"."
    } else {
        &path[i..]
    }
}

pub fn open_path(path: &[u8], oflags: u16, fdflags: u16) -> Result<i32, i32> {
    let path = sandbox_path(path);
    let dirfd = preopen_fd().ok_or(8)?;
    let rights = open_rights(dirfd);
    let mut opened = -1i32;
    let errno = unsafe {
        path_open(
            dirfd,
            0,
            path.as_ptr(),
            path.len() as u32,
            oflags,
            rights,
            rights,
            fdflags,
            &mut opened,
        )
    };
    if errno != ERRNO_SUCCESS {
        return Err(errno);
    }
    Ok(opened)
}

pub fn open_dir_path(path: &[u8]) -> Result<i32, i32> {
    let path = sandbox_path(path);
    let dirfd = preopen_fd().ok_or(8)?;
    let rights: u64 = 1 << 14; // FD_READDIR only: hosts reject dir opens carrying file rights with EISDIR
    let mut opened = -1i32;
    let errno = unsafe {
        path_open(
            dirfd,
            LOOKUPFLAGS_SYMLINK_FOLLOW,
            path.as_ptr(),
            path.len() as u32,
            OFLAGS_DIRECTORY,
            rights,
            rights,
            0,
            &mut opened,
        )
    };
    if errno != ERRNO_SUCCESS {
        return Err(errno);
    }
    Ok(opened)
}

pub fn readdir(fd: i32, cookie: u64, buf: &mut [u8]) -> Result<usize, i32> {
    let mut nread = 0u32;
    let errno = unsafe {
        fd_readdir(fd, buf.as_mut_ptr(), buf.len() as u32, cookie, &mut nread)
    };
    if errno != ERRNO_SUCCESS {
        return Err(errno);
    }
    Ok((nread as usize).min(buf.len()))
}

pub fn stat_path(path: &[u8], follow: bool) -> Result<Filestat, i32> {
    let path = sandbox_path(path);
    let dirfd = preopen_fd().ok_or(8)?;
    let mut buf = Filestat {
        dev: 0,
        ino: 0,
        filetype: 0,
        nlink: 0,
        size: 0,
        atim: 0,
        mtim: 0,
        ctim: 0,
    };
    let flags = if follow {
        LOOKUPFLAGS_SYMLINK_FOLLOW
    } else {
        0
    };
    let errno =
        unsafe { path_filestat_get(dirfd, flags, path.as_ptr(), path.len() as u32, &mut buf) };
    if errno != ERRNO_SUCCESS {
        return Err(errno);
    }
    Ok(buf)
}

pub fn create_directory(path: &[u8]) -> Result<(), i32> {
    let path = sandbox_path(path);
    let dirfd = preopen_fd().ok_or(8)?;
    let errno = unsafe { path_create_directory(dirfd, path.as_ptr(), path.len() as u32) };
    if errno == ERRNO_SUCCESS {
        Ok(())
    } else {
        Err(errno)
    }
}

pub fn remove_directory(path: &[u8]) -> Result<(), i32> {
    let path = sandbox_path(path);
    let dirfd = preopen_fd().ok_or(8)?;
    let errno = unsafe { path_remove_directory(dirfd, path.as_ptr(), path.len() as u32) };
    if errno == ERRNO_SUCCESS {
        Ok(())
    } else {
        Err(errno)
    }
}

pub fn unlink_file(path: &[u8]) -> Result<(), i32> {
    let path = sandbox_path(path);
    let dirfd = preopen_fd().ok_or(8)?;
    let errno = unsafe { path_unlink_file(dirfd, path.as_ptr(), path.len() as u32) };
    if errno == ERRNO_SUCCESS {
        Ok(())
    } else {
        Err(errno)
    }
}

pub fn rename_path(from: &[u8], to: &[u8]) -> Result<(), i32> {
    let from = sandbox_path(from);
    let to = sandbox_path(to);
    let dirfd = preopen_fd().ok_or(8)?;
    let errno = unsafe {
        path_rename(
            dirfd,
            from.as_ptr(),
            from.len() as u32,
            dirfd,
            to.as_ptr(),
            to.len() as u32,
        )
    };
    if errno == ERRNO_SUCCESS {
        Ok(())
    } else {
        Err(errno)
    }
}

pub fn symlink_path(target: &[u8], link: &[u8]) -> Result<(), i32> {
    let link = sandbox_path(link);
    let dirfd = preopen_fd().ok_or(8)?;
    let errno = unsafe {
        path_symlink(
            target.as_ptr(),
            target.len() as u32,
            dirfd,
            link.as_ptr(),
            link.len() as u32,
        )
    };
    if errno == ERRNO_SUCCESS {
        Ok(())
    } else {
        Err(errno)
    }
}

pub fn readlink_path(path: &[u8], buf: &mut [u8]) -> Result<usize, i32> {
    let path = sandbox_path(path);
    let dirfd = preopen_fd().ok_or(8)?;
    let mut nread = 0u32;
    let errno = unsafe {
        path_readlink(
            dirfd,
            path.as_ptr(),
            path.len() as u32,
            buf.as_mut_ptr(),
            buf.len() as u32,
            &mut nread,
        )
    };
    if errno != ERRNO_SUCCESS {
        return Err(errno);
    }
    Ok((nread as usize).min(buf.len()))
}

pub fn read_fd(fd: i32, buf: &mut [u8]) -> Result<usize, i32> {
    let mut iovec = Iovec {
        ptr: buf.as_mut_ptr() as u32,
        len: buf.len() as u32,
    };
    let mut nread = 0u32;
    let errno = unsafe { fd_read(fd, &mut iovec, 1, &mut nread) };
    if errno != ERRNO_SUCCESS {
        return Err(errno);
    }
    Ok((nread as usize).min(buf.len()))
}

pub fn write_fd_all(fd: i32, mut bytes: &[u8]) -> Result<(), i32> {
    while !bytes.is_empty() {
        let iovec = Iovec {
            ptr: bytes.as_ptr() as u32,
            len: bytes.len() as u32,
        };
        let mut written = 0u32;
        let errno = unsafe { fd_write(fd, &iovec, 1, &mut written) };
        if errno != ERRNO_SUCCESS {
            return Err(errno);
        }
        if written == 0 {
            return Err(29);
        }
        bytes = &bytes[(written as usize).min(bytes.len())..];
    }
    Ok(())
}

pub fn close_fd(fd: i32) {
    let _ = unsafe { fd_close(fd) };
}

pub fn seek_set(fd: i32, pos: u64) -> Result<(), i32> {
    let mut out = 0u64;
    let errno = unsafe { fd_seek(fd, pos as i64, WHENCE_SET, &mut out) };
    if errno == ERRNO_SUCCESS {
        Ok(())
    } else {
        Err(errno)
    }
}

pub fn tell_fd(fd: i32) -> Result<u64, i32> {
    let mut out = 0u64;
    let errno = unsafe { fd_tell(fd, &mut out) };
    if errno == ERRNO_SUCCESS {
        Ok(out)
    } else {
        Err(errno)
    }
}

pub fn set_size_fd(fd: i32, size: u64) -> Result<(), i32> {
    let errno = unsafe { fd_filestat_set_size(fd, size) };
    if errno == ERRNO_SUCCESS {
        Ok(())
    } else {
        Err(errno)
    }
}

pub fn sync_fd(fd: i32) -> Result<(), i32> {
    let errno = unsafe { fd_sync(fd) };
    if errno == ERRNO_SUCCESS {
        Ok(())
    } else {
        Err(errno)
    }
}

pub fn fd_is_character_device(fd: i32) -> bool {
    let mut stat = Fdstat {
        filetype: 0,
        flags: 0,
        rights_base: 0,
        rights_inheriting: 0,
    };
    (unsafe { fd_fdstat_get(fd, &mut stat) }) == ERRNO_SUCCESS
        && stat.filetype == FILETYPE_CHARACTER_DEVICE
}

pub fn environ_sizes() -> Result<(u32, u32), i32> {
    let mut count = 0u32;
    let mut size = 0u32;
    let errno = unsafe { environ_sizes_get(&mut count, &mut size) };
    if errno != ERRNO_SUCCESS {
        return Err(errno);
    }
    Ok((count, size))
}

pub fn environ_fill(ptrs: *mut *mut u8, buf: *mut u8) -> Result<(), i32> {
    let errno = unsafe { environ_get(ptrs, buf) };
    if errno == ERRNO_SUCCESS {
        Ok(())
    } else {
        Err(errno)
    }
}

const CLOCK_REALTIME: i32 = 0;
const CLOCK_MONOTONIC: i32 = 1;
const EVENTTYPE_CLOCK: u8 = 0;

pub fn clock_monotonic_nanos() -> u64 {
    let mut value = 0u64;
    let errno = unsafe { clock_time_get(CLOCK_MONOTONIC, 0, &mut value) };
    if errno != 0 {
        return 0;
    }
    value
}

pub fn clock_wall_ms() -> i64 {
    let mut value = 0u64;
    let errno = unsafe { clock_time_get(CLOCK_REALTIME, 0, &mut value) };
    if errno != 0 {
        return 0;
    }
    (value / 1_000_000).min(i64::MAX as u64) as i64
}

pub fn fill_random(buf: &mut [u8]) -> bool {
    let errno = unsafe { random_get(buf.as_mut_ptr(), buf.len()) };
    errno == 0
}

pub fn sleep_nanos(nanos: u64) {
    if nanos == 0 {
        return;
    }
    let subscription = Subscription {
        userdata: 0,
        tag: EVENTTYPE_CLOCK,
        clock: SubscriptionClock {
            id: CLOCK_MONOTONIC as u32,
            timeout: nanos,
            precision: 0,
            flags: 0,
        },
    };
    let mut event = Event {
        userdata: 0,
        error: 0,
        tag: 0,
        fd_readwrite: [0; 16],
    };
    let mut nevents = 0u32;
    let _ = unsafe { poll_oneoff(&subscription, &mut event, 1, &mut nevents) };
}

fn write_fd(fd: i32, mut bytes: &[u8]) -> bool {
    while !bytes.is_empty() {
        let iovec = Iovec {
            ptr: bytes.as_ptr() as u32,
            len: bytes.len() as u32,
        };
        let mut written = 0u32;
        let errno = unsafe { fd_write(fd, &iovec, 1, &mut written) };
        if errno != 0 || written == 0 {
            return false;
        }
        bytes = &bytes[(written as usize).min(bytes.len())..];
    }
    true
}

pub fn write_bytes(bytes: &[u8]) {
    write_fd(FD_STDOUT, bytes);
}

pub fn write_stdout_all(bytes: &[u8]) -> bool {
    write_fd(FD_STDOUT, bytes)
}

pub fn write_error_bytes(bytes: &[u8]) {
    write_fd(FD_STDERR, bytes);
}

pub fn write_str(text: &str) {
    write_bytes(text.as_bytes());
}

pub fn write_error_str(text: &str) {
    write_error_bytes(text.as_bytes());
}

pub fn exit(code: i32) -> ! {
    unsafe { proc_exit(code) }
}

pub fn format_i64(value: i64, out: &mut [u8; 32]) -> &[u8] {
    let mut buffer = StackBuffer::new();
    if core::fmt::Write::write_fmt(&mut buffer, format_args!("{value}")).is_err() {
        return b"?";
    }
    buffer.copy_into(out)
}

pub fn format_f64(value: f64, out: &mut [u8; 32]) -> &[u8] {
    let mut buffer = StackBuffer::new();
    if core::fmt::Write::write_fmt(&mut buffer, format_args!("{value}")).is_err() {
        return b"?";
    }
    buffer.copy_into(out)
}

struct StackBuffer {
    data: [u8; 64],
    len: usize,
}

impl StackBuffer {
    fn new() -> StackBuffer {
        StackBuffer {
            data: [0; 64],
            len: 0,
        }
    }

    fn copy_into<'a>(&self, out: &'a mut [u8; 32]) -> &'a [u8] {
        let mut n = 0;
        while n < self.len && n < out.len() {
            out[n] = self.data[n];
            n += 1;
        }
        &out[..n]
    }
}

impl core::fmt::Write for StackBuffer {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        for &byte in text.as_bytes() {
            if self.len == self.data.len() {
                return Err(core::fmt::Error);
            }
            self.data[self.len] = byte;
            self.len += 1;
        }
        Ok(())
    }
}

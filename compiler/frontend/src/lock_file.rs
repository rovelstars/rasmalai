use std::path::Path;

#[cfg(unix)]
pub struct LockFd(i32);

#[cfg(unix)]
impl Drop for LockFd {
    fn drop(&mut self) {
        unsafe {
            libc::flock(self.0, libc::LOCK_UN);
            libc::close(self.0);
        }
    }
}

#[cfg(unix)]
pub(crate) fn open_lock_path(path: &Path, create: bool) -> Option<i32> {
    use std::os::unix::ffi::OsStrExt;
    if create && let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok()?;
    }
    let cpath = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let flags = if create {
        libc::O_CREAT | libc::O_RDWR
    } else {
        libc::O_RDWR
    };
    let fd = unsafe { libc::open(cpath.as_ptr(), flags, 0o600) };
    (fd >= 0).then_some(fd)
}

#[cfg(unix)]
pub(crate) fn try_lock_file(path: &Path) -> Option<LockFd> {
    let fd = open_lock_path(path, true)?;
    if unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        unsafe { libc::close(fd) };
        None
    } else {
        Some(LockFd(fd))
    }
}

#[cfg(unix)]
pub fn acquire_blocking_lock_file(path: &Path) -> Option<LockFd> {
    let fd = open_lock_path(path, true)?;
    loop {
        if unsafe { libc::flock(fd, libc::LOCK_EX) } == 0 {
            return Some(LockFd(fd));
        }
        let interrupted = std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR);
        if !interrupted {
            unsafe { libc::close(fd) };
            return None;
        }
    }
}

#[cfg(not(unix))]
pub struct LockFd;

#[cfg(not(unix))]
pub fn acquire_blocking_lock_file(_path: &Path) -> Option<LockFd> {
    Some(LockFd)
}

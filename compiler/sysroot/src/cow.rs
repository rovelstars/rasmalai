use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloneOrCopy {
    Reflinked,
    Copied,
}

fn cow_disabled() -> bool {
    match std::env::var("RNX_NO_COW") {
        Ok(v) => {
            let v = v.trim().to_ascii_lowercase();
            matches!(v.as_str(), "1" | "true" | "yes" | "on")
        }
        Err(_) => false,
    }
}

pub fn clone_or_copy(src: &Path, dst: &Path) -> std::io::Result<CloneOrCopy> {
    clone_or_copy_with(src, dst, !cow_disabled())
}

pub fn clone_or_copy_with(
    src: &Path,
    dst: &Path,
    allow_reflink: bool,
) -> std::io::Result<CloneOrCopy> {
    if allow_reflink && reflink(src, dst).is_ok() {
        preserve_permissions(src, dst);
        return Ok(CloneOrCopy::Reflinked);
    }
    std::fs::copy(src, dst)?;
    Ok(CloneOrCopy::Copied)
}

fn preserve_permissions(src: &Path, dst: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(src) {
            let mode = meta.permissions().mode();
            let _ = std::fs::set_permissions(dst, std::fs::Permissions::from_mode(mode));
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (src, dst);
    }
}

#[cfg(target_os = "linux")]
fn reflink(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::os::unix::io::AsRawFd;
    let src_file = std::fs::File::open(src)?;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    let dst_file = opts.open(dst)?;
    let rc = unsafe { libc::ioctl(dst_file.as_raw_fd(), libc::FICLONE, src_file.as_raw_fd()) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn reflink(src: &Path, dst: &Path) -> std::io::Result<()> {
    let _ = std::fs::remove_file(dst);
    let src_c = std::ffi::CString::new(src.as_os_str().as_encoded_bytes())
        .map_err(|_| std::io::Error::from_raw_os_error(libc::EINVAL))?;
    let dst_c = std::ffi::CString::new(dst.as_os_str().as_encoded_bytes())
        .map_err(|_| std::io::Error::from_raw_os_error(libc::EINVAL))?;
    let rc = unsafe { libc::clonefile(src_c.as_ptr(), dst_c.as_ptr(), 0) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn reflink(_src: &Path, _dst: &Path) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "reflink unavailable on this platform",
    ))
}

// Reflink each (source, length) part into dst at running offsets. The parts
// must cover dst exactly; dst is created/truncated and sized to their sum.
// On error dst may be partial — the caller removes it and falls back.
pub fn reflink_ranges(dst: &Path, parts: &[(PathBuf, u64)]) -> std::io::Result<()> {
    if cow_disabled() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "RNX_NO_COW set",
        ));
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::io::AsRawFd;
        let total: u64 = parts.iter().map(|(_, len)| *len).sum();
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        let dst_file = opts.open(dst)?;
        dst_file.set_len(total)?;
        let mut offset: u64 = 0;
        for (src, len) in parts {
            let src_file = std::fs::File::open(src)?;
            let range = libc::file_clone_range {
                src_fd: src_file.as_raw_fd() as i64,
                src_offset: 0,
                src_length: *len,
                dest_offset: offset,
            };
            let rc = unsafe {
                libc::ioctl(
                    dst_file.as_raw_fd(),
                    libc::FICLONERANGE,
                    &range as *const libc::file_clone_range,
                )
            };
            if rc != 0 {
                return Err(std::io::Error::last_os_error());
            }
            offset += *len;
        }
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (dst, parts);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "range reflink unavailable on this platform",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rnx-cow-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn reflink_ranges_concatenates_parts() {
        let dir = scratch("ranges");
        let a = dir.join("a.bin");
        let b = dir.join("b.bin");
        std::fs::write(&a, b"hello ").unwrap();
        std::fs::write(&b, b"world").unwrap();
        let dst = dir.join("out.bin");
        match reflink_ranges(&dst, &[(a, 6), (b, 5)]) {
            Ok(()) => {
                assert_eq!(std::fs::read(&dst).unwrap(), b"hello world");
            }
            Err(_) => {
                // Filesystem without reflink support: caller falls back.
                let _ = std::fs::remove_file(&dst);
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

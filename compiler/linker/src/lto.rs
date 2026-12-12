use crate::{LinkError, LinkInput, TargetTriple};
use crate::native::{system_file_in, system_search_dirs_for};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use sysroot::Sysroot;

fn rustc_sysroot() -> Result<PathBuf, LinkError> {
    static CACHE: OnceLock<Result<PathBuf, String>> = OnceLock::new();
    let cached = CACHE.get_or_init(|| {
        let output = Command::new("rustc")
            .arg("--print")
            .arg("sysroot")
            .output()
            .map_err(|e| format!("cannot run rustc for LTO: {e}"))?;
        if !output.status.success() {
            return Err("rustc --print sysroot failed".to_string());
        }
        Ok(PathBuf::from(String::from_utf8_lossy(&output.stdout).trim()))
    });
    match cached {
        Ok(path) => Ok(path.clone()),
        Err(message) => Err(LinkError::NoLinker(message.clone())),
    }
}

pub fn find_rust_lld() -> Result<PathBuf, LinkError> {
    let sysroot = rustc_sysroot()?;
    let host = TargetTriple(crate::host_triple().0);
    let path = sysroot
        .join("lib/rustlib")
        .join(&host.0)
        .join("bin/gcc-ld/ld.lld");
    if path.is_file() {
        return Ok(path);
    }
    Err(LinkError::NoLinker(format!(
        "no rust-lld with LLVM plugin support at {} (install the rustc component `rust-std` for {})",
        path.display(),
        host.0
    )))
}

fn stage(inputs: &[LinkInput], dir: &Path) -> Result<(Vec<PathBuf>, Vec<PathBuf>, Vec<String>), LinkError> {
    let mut objects = Vec::new();
    let mut archives = Vec::new();
    let mut libs = Vec::new();
    for (index, input) in inputs.iter().enumerate() {
        match input {
            LinkInput::ObjectBytes(bytes) => {
                let path = dir.join(format!("bitcode{index}.bc"));
                std::fs::write(&path, bytes)
                    .map_err(|e| LinkError::Io(format!("{}: {e}", path.display())))?;
                objects.push(path);
            }
            LinkInput::ObjectPath(path) => objects.push(path.clone()),
            LinkInput::ArchiveBytes(bytes) => {
                let path = dir.join(format!("archive{index}.a"));
                std::fs::write(&path, bytes)
                    .map_err(|e| LinkError::Io(format!("{}: {e}", path.display())))?;
                archives.push(path);
            }
            LinkInput::ArchiveRef(bytes) | LinkInput::ArchiveRefKnown { bytes, .. } => {
                let path = dir.join(format!("archive{index}.a"));
                std::fs::write(&path, bytes)
                    .map_err(|e| LinkError::Io(format!("{}: {e}", path.display())))?;
                archives.push(path);
            }
            LinkInput::ArchivePath(path) => archives.push(path.clone()),
            LinkInput::Lib(name) => libs.push(name.clone()),
        }
    }
    Ok((objects, archives, libs))
}

fn bridge_archives_first(archives: &mut [PathBuf]) {
    archives.sort_by_key(|path| {
        !path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("librnx_rust_bridge"))
    });
}

pub fn link_lto(
    inputs: &[LinkInput],
    output: &Path,
    target: &TargetTriple,
    extra_lib_dirs: &[PathBuf],
) -> Result<(), LinkError> {
    let lld = find_rust_lld()?;
    let sysroot = Sysroot::discover(None);
    let dir = std::env::temp_dir().join(format!(
        "rnx-lto-{}-{}",
        std::process::id(),
        output.file_name().map(|s| s.to_string_lossy()).unwrap_or_default()
    ));
    std::fs::create_dir_all(&dir).map_err(|e| LinkError::Io(e.to_string()))?;
    let result = (|| {
        let (objects, mut archives, libs) = stage(inputs, &dir)?;
        // A bridge built with panic=unwind and the runtime built with
        // panic=abort both define __rust_start_panic. lld keeps the first
        // definition, so the bridge archive has to precede the runtime
        // archive or catch_unwind in generated futures stops working.
        bridge_archives_first(&mut archives);
        let crt = ["Scrt1.o", "crti.o", "crtbeginS.o"];
        let crt_end = ["crtendS.o", "crtn.o"];
        let mut cmd = Command::new(&lld);
        cmd.arg("--sysroot=/")
            .arg("--eh-frame-hdr")
            .arg("-m")
            .arg("elf_x86_64")
            .arg("-pie")
            .arg("--allow-multiple-definition")
            .arg("-dynamic-linker")
            .arg("/lib64/ld-linux-x86-64.so.2");
        for dir in system_search_dirs_for(&sysroot, &target.0).into_iter().chain(extra_lib_dirs.iter().cloned()) {
            cmd.arg("-L").arg(dir);
        }
        for name in crt {
            let path = system_file_in(&sysroot, &target.0, name)?;
            cmd.arg(path);
        }
        for path in &objects {
            cmd.arg(path);
        }
        for path in &archives {
            cmd.arg(path);
        }
        for name in crt_end {
            let path = system_file_in(&sysroot, &target.0, name)?;
            cmd.arg(path);
        }
        cmd.arg("--no-as-needed");
        for lib in ["c", "m", "pthread", "dl", "gcc_s"].iter().map(|name| name.to_string()).chain(libs.iter().cloned()) {
            cmd.arg(format!("-l{lib}"));
        }
        cmd.arg("-o").arg(output);
        let result = cmd
            .output()
            .map_err(|e| LinkError::Io(format!("cannot run rust-lld: {e}")))?;
        if !result.status.success() {
            return Err(LinkError::LinkFailed(
                String::from_utf8_lossy(&result.stderr).trim().to_string(),
            ));
        }
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&dir);
    result
}

#[cfg(test)]
mod tests {
    use super::bridge_archives_first;
    use std::path::PathBuf;

    #[test]
    fn bridge_archive_precedes_runtime_archive() {
        let mut archives = vec![
            PathBuf::from("/link/libruntime_native.a"),
            PathBuf::from("/link/librnx_rust_bridge.a"),
            PathBuf::from("/link/libother.a"),
        ];
        bridge_archives_first(&mut archives);
        let names: Vec<_> = archives
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, ["librnx_rust_bridge.a", "libruntime_native.a", "libother.a"]);
    }
}

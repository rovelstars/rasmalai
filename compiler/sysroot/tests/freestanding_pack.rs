use std::fs;
use std::path::{Path, PathBuf};

use sysroot::build::{BuildOptions, build};
use sysroot::pack::Pack;
use sysroot::target::Target;

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "rnx-fs-pack-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn none_packs_are_freestanding_and_self_contained() {
    let scratch = Scratch::new("none");
    let runtime = scratch.path().join("libruntime_native.a");
    fs::write(&runtime, b"freestanding archive").unwrap();

    for triple in ["x86_64-unknown-none", "aarch64-unknown-none"] {
        let target = Target::parse(triple).unwrap();
        let out = scratch.path().join(format!("pack-{triple}"));
        let built = build(
            &target,
            &out,
            &BuildOptions {
                runtime: Some(runtime.clone()),
                ..BuildOptions::default()
            },
        )
        .unwrap();
        assert_eq!(built.target, triple);
        assert_eq!(built.digest, pack_digest(&out));

        let pack = Pack::load(&out).unwrap();
        let manifest = &pack.manifest;
        assert_eq!(manifest.target, triple);
        assert_eq!(manifest.prelude, "@std/freestanding");
        assert_eq!(manifest.libc, "none");
        assert_eq!(manifest.object, "elf");
        if triple == "x86_64-unknown-none" {
            assert_eq!(manifest.capabilities, ["alloc", "hardware"]);
        } else {
            assert_eq!(manifest.capabilities, ["alloc"]);
        }
        assert_eq!(manifest.tier, 3);
        assert_eq!(manifest.pointer_width, 64);
        assert!(manifest.link.crt.is_empty());
        assert!(manifest.link.crt_end.is_empty());
        assert!(manifest.link.libs.is_empty());
        assert!(manifest.link.builtins.is_none());
        assert_eq!(manifest.link.search, [format!("lib/rustlib/{triple}/lib")]);
        assert_eq!(manifest.runtime.file, "libruntime_native.a");
        let runtime_sha = sysroot::pack::file_sha256(&runtime).unwrap();
        assert_eq!(manifest.runtime.sha256.as_deref(), Some(runtime_sha.as_str()));

        let lib = out.join(format!("lib/rustlib/{triple}/lib"));
        let staged: Vec<_> = fs::read_dir(&lib)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(staged, ["libruntime_native.a"]);
    }
}

fn pack_digest(dir: &Path) -> String {
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.join(sysroot::MANIFEST_FILE)).unwrap()).unwrap();
    manifest["integrity"]["digest"]
        .as_str()
        .unwrap()
        .to_string()
}


use cli::args::BridgeAction;
use diagnostics::{Code, Diagnostic};
use frontend::checksum::Sha256;
use frontend::oci::{self, AssembleInput};
use frontend::project::validate_artifact_ref;
use frontend::rustdep::bridge_targets::{self, BRIDGE_TARGETS};
use frontend::rustdep::{bridge, build_layout, graph};
use frontend::rustdep::oci_bridge::{
    self, BridgeMetadata, METADATA_ANNOTATION, ROLE, TITLES, TITLE_METADATA, TITLE_STATIC,
    TITLE_WRAPPERS,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn fail(error: Diagnostic) -> ! {
    eprintln!("{error}");
    std::process::exit(1);
}

fn error(message: impl Into<String>) -> Diagnostic {
    Diagnostic::new(Code::E108, message)
}

pub(super) fn run_bridge(action: BridgeAction) {
    match action {
        BridgeAction::Pin { digest } => run_pin(&digest),
        BridgeAction::Stage { target } => run_stage(target.as_deref()),
        BridgeAction::Publish { repo, push_url, token, username, allow_partial, dry_run } => {
            run_publish(repo, push_url, token, username, allow_partial, dry_run)
        }
        BridgeAction::Verify { dir, target } => run_verify(&dir, target.as_deref()),
    }
}

fn run_pin(digest: &str) {
    if !oci::is_artifact_digest(digest) {
        fail(error(format!(
            "bridge index digest must be `sha256:<64 lowercase hex>`, got `{digest}`"
        )));
    }
    let root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let path = root.join(frontend::deplock::LOCK_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) => fail(error(format!("cannot read `{}`: {e}", path.display()))),
    };
    let updated = if let Some(start) = text.find("rust: {") {
        let mut out = text[..start + 7].to_string();
        let rest = &text[start + 7..];
        let re = regex_like_artifact_digest(rest);
        if let Some((begin, end)) = re {
            out.push_str(&rest[..begin]);
            out.push_str(&format!("artifactDigest: \"{digest}\","));
            out.push_str(&rest[end..]);
        } else {
            out.push_str(&format!("\n        artifactDigest: \"{digest}\","));
            out.push_str(rest);
        }
        out
    } else {
        fail(error("Project.deplock has no `rust` block; run `rnx lock` first"));
    };
    if let Err(e) = std::fs::write(&path, updated) {
        fail(error(format!("cannot write `{}`: {e}", path.display())));
    }
    println!("pinned rust bridge index {digest}");
}

fn regex_like_artifact_digest(text: &str) -> Option<(usize, usize)> {
    let key = "artifactDigest:";
    let start = text.find(key)?;
    let after = &text[start + key.len()..];
    let quote = after.find('"')?;
    let end_quote = after[quote + 1..].find('"')? + quote + 2;
    Some((start, start + key.len() + end_quote))
}

fn run_stage(requested_target: Option<&str>) {
    let root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let target = requested_target
        .map(str::to_string)
        .unwrap_or_else(frontend::native::host_triple);
    if !bridge_targets::is_supported(&target) {
        fail(error(format!(
            "target `{target}` is not in the v1 bridge target list: {}",
            BRIDGE_TARGETS.join(", ")
        )));
    }
    let manifest = frontend::project::load_manifest(&root).ok().flatten();
    let configs: Vec<(PathBuf, frontend::project::ProjectConfig)> = match &manifest {
        Some(manifest) => match &manifest.workspace {
            Some(workspace) => frontend::project::resolve_workspace_members(&root, workspace)
                .ok()
                .map(|members| {
                    members
                        .values()
                        .map(|(dir, cfg)| (dir.clone(), cfg.clone()))
                        .collect()
                })
                .unwrap_or_default(),
            None => manifest
                .project
                .clone()
                .into_iter()
                .map(|cfg| (root.clone(), cfg))
                .collect(),
        },
        None => Vec::new(),
    };
    let lock = frontend::deplock::ProjectDepLock::load(&root).ok().flatten();
    let Some(graph) = lock.as_ref().and_then(|lock| lock.rust.as_ref()) else {
        fail(error("no Rust graph in Project.deplock; run `rnx lock` first"));
    };
    let entries: Vec<(&std::path::Path, &frontend::project::ProjectConfig)> = configs
        .iter()
        .map(|(dir, cfg)| (dir.as_path(), cfg))
        .collect();
    let requests = graph::requests_from_configs(&entries);
    let toolchain = match frontend::rustdep::toolchain::detect_toolchain() {
        Ok(toolchain) => toolchain,
        Err(message) => fail(error(message)),
    };
    let inputs = frontend::rustdep::bridge::BridgeInputs {
        requests: requests.clone(),
        rustc_version: toolchain.rustc.clone(),
        llvm_version: toolchain.llvm.clone(),
        host: target.clone(),
        profile: frontend::rustdep::bridge::BridgeProfile::Release,
        lto: frontend::rustdep::bridge::LtoMode::Off,
        used_symbols: Vec::new(),
        native_trace: false,
        jobs: cli::resolve_jobs(None),
    };
    let key = frontend::rustdep::bridge::bridge_cache_key(&inputs);
    let artifact = match frontend::rustdep::artifact::build_bridge(
        &root,
        &key,
        &inputs,
        &toolchain,
    ) {
        Ok(artifact) => artifact,
        Err(e) => fail(e),
    };
    let source = bridge::bridge_dir(&root, &key);
    let stage = oci_bridge::publish_bridge_stage(&root, &target);
    if let Err(e) = std::fs::create_dir_all(&stage) {
        fail(error(format!("cannot create `{}`: {e}", stage.display())));
    }
    let layout = std::fs::read_to_string(source.join("wrapper-layout"))
        .unwrap_or_default()
        .trim()
        .to_string();
    let mut metadata = BridgeMetadata::from_inputs(
        &inputs,
        &graph.cargo_lock_digest,
        &graph.surface_digests,
        &layout,
        &artifact.native_libs,
    );
    metadata.target = target.clone();
    for title in TITLES {
        if title == TITLE_METADATA {
            continue;
        }
        let bytes = if title == TITLE_WRAPPERS {
            match wrappers_archive(&root, &layout) {
                Ok(bytes) => bytes,
                Err(e) => fail(e),
            }
        } else {
            let path = if title == TITLE_STATIC {
                artifact.static_path.clone()
            } else {
                source.join(title)
            };
            match std::fs::read(&path) {
                Ok(bytes) => bytes,
                Err(e) => fail(error(format!(
                    "cannot read `{}` (build the bridge locally first): {e}",
                    path.display()
                ))),
            }
        };
        metadata.layer_digests.insert(
            title.to_string(),
            format!("sha256:{}", Sha256::hexdigest(&bytes)),
        );
        if let Err(e) = std::fs::write(stage.join(title), &bytes) {
            fail(error(format!("cannot write staged `{title}`: {e}")));
        }
    }
    if let Err(e) = std::fs::write(stage.join(TITLE_METADATA), metadata.canonical_bytes()) {
        fail(error(format!("cannot write `{TITLE_METADATA}`: {e}")));
    }
    eprintln!(
        "notice: staged rust bridge for `{target}` under `{}`",
        stage.display()
    );
}

fn copy_tree(source: &Path, dest: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dest)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let name = entry.file_name();
        let target = dest.join(&name);
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn wrappers_archive(root: &Path, layout: &str) -> Result<Vec<u8>, Diagnostic> {
    if layout.is_empty() || layout.contains(['/', '\\']) || layout == "." || layout == ".." {
        return Err(error(format!("bad wrapper layout digest `{layout}`")));
    }
    let source = build_layout::builds_root().join(layout);
    let staged = root
        .join(".rnx-cache")
        .join("publish-bridge")
        .join(format!(".layout-{layout}"));
    let _ = std::fs::remove_dir_all(&staged);
    copy_tree(&source, &staged)
        .map_err(|e| error(format!("cannot stage wrapper layout `{}`: {e}", source.display())))?;
    let archive = oci::archive_pack_dir(&staged);
    let _ = std::fs::remove_dir_all(&staged);
    archive
}

fn stage_inputs(root: &Path, target: &str) -> Result<Vec<AssembleInput>, Diagnostic> {
    let dir = oci_bridge::publish_bridge_stage(root, target);
    let metadata_bytes = std::fs::read(dir.join(TITLE_METADATA))
        .map_err(|e| error(format!("cannot read staged `{TITLE_METADATA}`: {e}")))?;
    let metadata = oci_bridge::BridgeMetadata::parse(&metadata_bytes)?;
    if !metadata.is_canonical() {
        return Err(error(format!(
            "staged {TITLE_METADATA} for `{target}` is not the canonical release bridge"
        )));
    }
    if metadata.target != target {
        return Err(error(format!(
            "staged {TITLE_METADATA} names target `{}`, expected `{target}`",
            metadata.target
        )));
    }
    let graph_digest = metadata.graph_digest();
    let mut inputs = Vec::new();
    for title in TITLES {
        let path = dir.join(title);
        let bytes = std::fs::read(&path)
            .map_err(|e| error(format!("cannot read staged layer `{}`: {e}", path.display())))?;
        if title != TITLE_METADATA {
            let want = metadata.layer_digests.get(title).ok_or_else(|| {
                error(format!("{TITLE_METADATA} for `{target}` has no digest for `{title}`"))
            })?;
            let got = format!("sha256:{}", Sha256::hexdigest(&bytes));
            if got != *want {
                return Err(error(format!(
                    "staged `{title}` hashes to {got}, but {TITLE_METADATA} records {want}"
                )));
            }
        }
        let mut annotations = BTreeMap::new();
        annotations.insert(METADATA_ANNOTATION.to_string(), graph_digest.clone());
        let layer_media_type = match title {
            TITLE_METADATA => Some("application/vnd.rasmalai.rust-bridge.metadata+json".to_string()),
            TITLE_WRAPPERS => Some("application/vnd.oci.image.layer.v1.tar+gzip".to_string()),
            _ => None,
        };
        inputs.push(AssembleInput {
            role: ROLE.to_string(),
            title: title.to_string(),
            kind: oci_bridge::KIND.to_string(),
            target: target.to_string(),
            platform: bridge_targets::platform(target),
            generator: format!("{} {}", oci_bridge::GENERATOR_NAME, env!("CARGO_PKG_VERSION")),
            upstream: metadata.upstream.clone(),
            source: None,
            bytes,
            annotations,
            layer_media_type,
        });
    }
    Ok(inputs)
}

fn staged_targets(root: &Path) -> Vec<String> {
    let root_dir = root.join(".rnx-cache").join("publish-bridge");
    let Ok(entries) = std::fs::read_dir(&root_dir) else {
        return Vec::new();
    };
    let mut targets: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.path().is_dir())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| bridge_targets::is_supported(name))
        .filter(|name| {
            let dir = oci_bridge::publish_bridge_stage(root, name);
            TITLES.iter().all(|title| dir.join(title).is_file())
        })
        .collect();
    targets.sort();
    targets
}

fn run_publish(
    repo: Option<String>,
    push_url: Option<String>,
    token: Option<String>,
    username: Option<String>,
    allow_partial: bool,
    dry_run: bool,
) {
    let root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let repo = repo
        .or_else(|| {
            frontend::project::load_manifest(&root)
                .ok()
                .flatten()
                .and_then(|manifest| manifest.project)
                .and_then(|config| config.rust_bridge_artifacts)
        })
        .unwrap_or_else(|| {
            fail(error(
                "no rust bridge repo: pass `--repo` or declare `rustBridgeArtifacts` in Project.config",
            ))
        });
    if let Err(message) = validate_artifact_ref(&repo) {
        fail(error(format!("bad rust bridge repo `{repo}`: {message}")));
    }
    let targets = if allow_partial {
        staged_targets(&root)
    } else {
        BRIDGE_TARGETS.iter().map(|target| (*target).to_string()).collect()
    };
    if targets.is_empty() {
        fail(error(format!(
            "nothing staged: place {} under `.rnx-cache/publish-bridge/<triple>/{ROLE}/`",
            TITLES.join(", ")
        )));
    }
    let mut inputs = Vec::new();
    for target in &targets {
        match stage_inputs(&root, target) {
            Ok(mut staged) => inputs.append(&mut staged),
            Err(e) => fail(e),
        }
    }
    let assembly = match oci::assemble_index(&inputs) {
        Ok(assembly) => assembly,
        Err(e) => fail(e),
    };
    if let Err(e) = oci_bridge::verify_bridge_index(
        &assembly.index_bytes,
        &assembly.digest,
        &targets.iter().map(String::as_str).collect::<Vec<_>>(),
        None,
        None,
    ) {
        fail(e);
    }

    if dry_run {
        let out = root.join(".rnx-cache").join("publish-bridge").join("index");
        let manifests_dir = out.join("manifests");
        let blobs_dir = out.join("blobs");
        for dir in [&manifests_dir, &blobs_dir] {
            if let Err(e) = std::fs::create_dir_all(dir) {
                fail(error(format!("cannot create `{}`: {e}", dir.display())));
            }
        }
        for (digest, bytes) in assembly.manifests.iter().chain(assembly.blobs.iter()) {
            let hex = digest.strip_prefix("sha256:").unwrap_or(digest);
            let is_manifest = assembly.manifests.iter().any(|(d, _)| d == digest);
            let dir = if is_manifest { &manifests_dir } else { &blobs_dir };
            if let Err(e) = std::fs::write(dir.join(hex), bytes) {
                fail(error(format!("cannot write index artifact: {e}")));
            }
        }
        if let Err(e) = std::fs::write(out.join("index.json"), &assembly.index_bytes) {
            fail(error(format!("cannot write index.json: {e}")));
        }
        if let Err(e) = std::fs::write(out.join("digest.txt"), format!("{}\n", assembly.digest)) {
            fail(error(format!("cannot write digest.txt: {e}")));
        }
        println!("{}", assembly.digest);
        eprintln!("notice: verified bridge index written to `{}` (no push)", out.display());
        return;
    }

    let token = token
        .or_else(|| std::env::var(oci::OCI_TOKEN_ENV).ok())
        .filter(|value| !value.trim().is_empty());
    let username = username
        .or_else(|| std::env::var(oci::OCI_USERNAME_ENV).ok())
        .filter(|name| !name.trim().is_empty());
    let (registry, repo_path) = match oci::split_bare(&repo) {
        Ok(parts) => parts,
        Err(e) => fail(e),
    };
    let base = push_url
        .or_else(|| std::env::var(oci::PUSH_URL_ENV).ok())
        .unwrap_or_else(|| format!("{}://{registry}", oci::oci_scheme(&registry)));
    let auth = token.as_deref().map(|token| cli::publish::PushAuth {
        username: username.as_deref(),
        token,
    });
    if let Err(e) = cli::publish::push_assembly_as(&base, &repo_path, "latest", auth, &assembly) {
        fail(e);
    }
    let marker = root.join(".rnx-cache").join("publish-bridge").join("index-digest.txt");
    if let Some(parent) = marker.parent()
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        fail(error(format!("cannot create `{}`: {e}", parent.display())));
    }
    if let Err(e) = std::fs::write(&marker, format!("{}\n", assembly.digest)) {
        fail(error(format!("cannot write `{}`: {e}", marker.display())));
    }
    println!("{}", assembly.digest);
    eprintln!(
        "notice: pushed {} rust-bridge layers for `{repo}` (index {})",
        inputs.len(),
        assembly.digest
    );
}

fn run_verify(dir: &Path, target: Option<&str>) {
    let index_path = dir.join("index.json");
    let digest_path = dir.join("digest.txt");
    let index_bytes = match std::fs::read(&index_path) {
        Ok(bytes) => bytes,
        Err(e) => fail(error(format!("cannot read `{}`: {e}", index_path.display()))),
    };
    let asserted = match std::fs::read_to_string(&digest_path) {
        Ok(text) => text.trim().to_string(),
        Err(e) => fail(error(format!("cannot read `{}`: {e}", digest_path.display()))),
    };
    let required: Vec<&str> = match target {
        Some(target) => vec![target],
        None => BRIDGE_TARGETS.to_vec(),
    };
    let result = oci_bridge::verify_bridge_index(
        &index_bytes,
        &asserted,
        &required,
        Some(&dir.join("manifests")),
        Some(&dir.join("blobs")),
    );
    match result {
        Ok(()) => println!("rust bridge index ok: {asserted} ({} target(s))", required.len()),
        Err(e) => fail(e),
    }
}

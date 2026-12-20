use diagnostics::theme::{AuraColor, AuraTheme};
use frontend::cache::{self, CachePolicy, SnapshotSource};
use std::path::{Path, PathBuf};

fn size(theme: &AuraTheme, bytes: u64) -> String {
    cli::telemetry::fmt_bytes(theme, bytes)
}

fn row(theme: &AuraTheme, label: &str, amount: &str, detail: &str) {
    let label = format!("{label:<9}");
    let amount = format!("{amount:>10}");
    println!(
        "{}{}{}{}",
        theme.paint(AuraColor::Purple, &label),
        theme.paint(AuraColor::Orange, &amount),
        if detail.is_empty() { "" } else { "  " },
        theme.paint(AuraColor::Muted, detail)
    );
}

fn json_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() => out.push_str(&format!("\\u{:04x}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out
}

fn policy_for(global: &Path, max_bytes: Option<u64>) -> CachePolicy {
    let base = CachePolicy::from_env_for_dir(global);
    match max_bytes {
        Some(value) => {
            let mut policy = CachePolicy::resolve(
                value,
                base.store_budget_bytes,
                base.project_budget_bytes,
                Some(base.free_floor_bytes),
                base.free_bytes,
                base.total_bytes,
            );
            policy.project_grace_secs = base.project_grace_secs;
            policy.auto_gc_enabled = base.auto_gc_enabled;
            policy.snapshot_ttl_secs = base.snapshot_ttl_secs;
            policy
        }
        None => base,
    }
}

fn bucket_all(usage: &cache::GlobalCacheUsage, global: &Path, root: &Path) -> u64 {
    let key = root
        .strip_prefix(global)
        .ok()
        .and_then(|rel| rel.components().next())
        .and_then(|c| c.as_os_str().to_str());
    match key.and_then(|k| usage.buckets.get(k)) {
        Some(bucket) => bucket.all_bytes,
        None => cache::dir_usage_bytes(root),
    }
}

pub(super) fn auto_gc_at_completion(global: &Path, current_roots: &[PathBuf]) {
    let policy = CachePolicy::from_env_for_dir(global);
    run_completion_gc(global, current_roots, &policy);
}

fn run_completion_gc(global: &Path, current_roots: &[PathBuf], policy: &CachePolicy) {
    let _ = frontend::cache::auto_gc_at_completion(global, current_roots);
    let _ = frontend::rustdep::rustdoc::auto_prune_wrappers_cache_at(
        global,
        policy,
        cache::unix_now_secs(),
    );
}

fn prune_wrapper_family(policy: &CachePolicy) -> u64 {
    prune_wrapper_family_at(policy, &cache::global_cache_dir(), cache::unix_now_secs())
}

fn prune_wrapper_family_at(policy: &CachePolicy, global: &Path, now_secs: u64) -> u64 {
    let protected = frontend::cache_gc::collect_lease_keys(
        &frontend::cache_gc::lease_dir(global),
        now_secs,
    );
    let mut freed = 0u64;
    for pool in ["bridge-wrappers", "bridge-surfaces", "bridge-builds"] {
        let mut wrapper_policy =
            frontend::rustdep::rustdoc::WrapperPrunePolicy::new(policy.pool_target(pool), now_secs);
        wrapper_policy.protected_names = protected.clone();
        freed = freed.saturating_add(
            frontend::rustdep::rustdoc::prune_wrappers_at_policy(
                &global.join(pool),
                &wrapper_policy,
            )
            .freed_bytes,
        );
    }
    freed
}

fn cargo_workspace_root(start: &Path) -> Option<PathBuf> {
    let mut dir = if start.is_file() {
        start.parent()?.to_path_buf()
    } else {
        start.to_path_buf()
    };
    if dir.is_relative() {
        dir = std::env::current_dir().ok()?.join(dir);
    }
    loop {
        let manifest = dir.join("Cargo.toml");
        if manifest.is_file()
            && std::fs::read_to_string(&manifest)
                .map(|text| text.lines().any(|line| line.trim() == "[workspace]"))
                .unwrap_or(false)
        {
            return Some(std::fs::canonicalize(&dir).unwrap_or(dir));
        }
        dir = dir.parent()?.to_path_buf();
    }
}

fn env_cargo_target_dir() -> Option<PathBuf> {
    std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
}

fn resolve_cargo_target_dir(
    cwd: &Path,
    fallback_root: &Path,
    explicit: Option<&Path>,
    env_target: Option<&Path>,
) -> PathBuf {
    if let Some(path) = explicit {
        return path.to_path_buf();
    }
    if let Some(path) = env_target {
        return if path.is_absolute() {
            path.to_path_buf()
        } else {
            cwd.join(path)
        };
    }
    match cargo_workspace_root(cwd) {
        Some(root) => root.join("target"),
        None => fallback_root.join("target"),
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    if let (Ok(ca), Ok(cb)) = (a.canonicalize(), b.canonicalize()) {
        return ca == cb;
    }
    a == b
}

fn prune_workspace_cargo_at(
    target: &Path,
    global: &Path,
    bridge_target: &Path,
    now_secs: u64,
    dry_run: bool,
) -> Option<frontend::cache_gc::GcReport> {
    if target.parent().is_none() || same_path(target, bridge_target) || same_path(target, global) {
        return None;
    }
    if let (Ok(target), Ok(global)) = (target.canonicalize(), global.canonicalize())
        && (target == global || target.starts_with(&global))
    {
        return None;
    }
    let mut opts = frontend::cache_gc::GcOptions::new(now_secs);
    opts.protected_names =
        frontend::cache_gc::collect_lease_keys(&frontend::cache_gc::lease_dir(global), now_secs);
    frontend::cache_gc::gc_cargo_target_with_lock_file(
        target,
        &frontend::cache_gc::cargo_target_lock_path(target),
        &opts,
        dry_run,
    )
}

struct BridgeEpochOutcome {
    current_bytes: u64,
    over_cap: bool,
    live_leases: bool,
    rotated_to: Option<PathBuf>,
    swept_count: usize,
    swept_bytes: u64,
}

fn prune_bridge_epoch_at(
    global: &Path,
    base: &Path,
    cap_bytes: u64,
    now_secs: u64,
    dry_run: bool,
) -> Option<BridgeEpochOutcome> {
    if !base.is_dir() {
        return None;
    }
    let current = frontend::cache_gc::bridge_epoch_root(base);
    let current_bytes = cache::dir_usage_bytes(&current);
    let leases = frontend::cache_gc::collect_lease_keys(
        &frontend::cache_gc::lease_dir(global),
        now_secs,
    );
    let other_leases = frontend::cache_gc::collect_lease_keys_excluding_own_process(
        &frontend::cache_gc::lease_dir(global),
        now_secs,
    );
    let live_leases = !other_leases.is_empty();
    let over_cap = current_bytes > cap_bytes && !live_leases;
    let mut rotated_to = None;
    if over_cap && !dry_run {
        rotated_to = frontend::cache_gc::rotate_bridge_epoch_under_lock(base, false);
    }
    let mut opts = frontend::cache_gc::GcOptions::new(now_secs);
    opts.protected_names = leases;
    let plan = frontend::cache_gc::plan_dead_bridge_epochs(base, &opts);
    let outcome = BridgeEpochOutcome {
        current_bytes,
        over_cap,
        live_leases,
        rotated_to,
        swept_count: plan.candidates.len(),
        swept_bytes: plan.candidate_bytes,
    };
    if !dry_run {
        frontend::cache_gc::apply_gc_plan(&plan, false);
    }
    Some(outcome)
}

fn report_bridge_epoch(theme: &AuraTheme, outcome: &BridgeEpochOutcome, cap_bytes: u64, dry_run: bool) {
    if outcome.live_leases {
        println!("  cargo bridge epochs: rotation skipped, live lease present");
    } else if let Some(new_root) = &outcome.rotated_to {
        println!(
            "  cargo bridge epoch rotated to {} (previous epoch was {})",
            new_root.display(),
            size(theme, outcome.current_bytes)
        );
    } else if outcome.over_cap && dry_run {
        println!(
            "  cargo bridge epochs: would rotate current epoch ({}) over cap ({})",
            size(theme, outcome.current_bytes),
            size(theme, cap_bytes)
        );
    } else if outcome.over_cap {
        println!("  cargo bridge epochs: rotation skipped, bridge target lock held");
    }
    if outcome.swept_count > 0 {
        println!(
            "  cargo bridge epochs: {} {} dead epoch(s) ({})",
            if dry_run { "would remove" } else { "removed" },
            outcome.swept_count,
            size(theme, outcome.swept_bytes)
        );
    }
}

pub(super) fn run_cache(action: cli::args::CacheAction) {
    let theme = AuraTheme::active();
    match action {
        cli::args::CacheAction::Prune {
            max_bytes,
            dry_run,
            projects,
            cargo,
            cargo_target_dir,
        } => {
            let global = cache::global_cache_dir();
            let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            let root = frontend::project::find_project_root(&cwd).unwrap_or_else(|| cwd.clone());
            let policy = policy_for(&global, max_bytes);
            let now = cache::unix_now_secs();
            cache::register_project(&global, &root, None, now);
            if dry_run {
                let (usage, source, _) = cache::global_cache_usage_cached(
                    &global,
                    false,
                    policy.snapshot_ttl_secs,
                    now,
                );
                println!(
                    "Dry run: nothing deleted (usage {})",
                    match source {
                        SnapshotSource::Snapshot => "from snapshot",
                        SnapshotSource::Scan => "from scan",
                    }
                );
                let pool_rows: [(&str, u64); 6] = [
                    (
                        "products",
                        usage
                            .buckets
                            .get(frontend::products::PRODUCTS_DIR)
                            .map(|b| b.product_bytes)
                            .unwrap_or(0),
                    ),
                    (
                        "objects",
                        usage
                            .buckets
                            .get(frontend::products::GLOBAL_OBJECTS_DIR)
                            .map(|b| b.object_bytes)
                            .unwrap_or(0),
                    ),
                    (
                        "rust-bridge-target",
                        bucket_all(
                            &usage,
                            &global,
                            &frontend::rustdep::bridge::bridge_target_root(&root),
                        ),
                    ),
                    (
                        "bridge-wrappers",
                        bucket_all(
                            &usage,
                            &global,
                            &frontend::rustdep::rustdoc::wrappers_root(),
                        ),
                    ),
                    (
                        "bridge-surfaces",
                        bucket_all(
                            &usage,
                            &global,
                            &frontend::rustdep::surface::surfaces_root(),
                        ),
                    ),
                    (
                        "bridge-builds",
                        bucket_all(
                            &usage,
                            &global,
                            &frontend::rustdep::build_layout::builds_root(),
                        ),
                    ),
                ];
                for (pool, used) in pool_rows {
                    let target = policy.pool_target(pool);
                    println!(
                        "  {pool}: now {}, target {}, would prune at least {}",
                        size(&theme, used),
                        size(&theme, target),
                        size(&theme, used.saturating_sub(target))
                    );
                }
                let project_used = cache::project_usage_bytes(&root);
                let project_target = policy.pool_target("project");
                println!(
                    "  project: now {}, target {}, would prune at least {}",
                    size(&theme, project_used),
                    size(&theme, project_target),
                    size(&theme, project_used.saturating_sub(project_target))
                );
                if projects {
                    let candidates = cache::orphaned_project_caches(
                        &global,
                        now,
                        policy.project_grace_secs,
                        Some(&root),
                    );
                    if candidates.is_empty() {
                        println!("  stale project caches: none");
                    }
                    for candidate in &candidates {
                        println!(
                            "  stale project cache: {} ({})",
                            candidate.cache_dir.display(),
                            size(&theme, cache::dir_usage_bytes(&candidate.cache_dir))
                        );
                    }
                }
                if cargo {
                    match frontend::rustdep::artifact::plan_bridge_cargo_gc(&root, now) {
                        Some(report) => println!(
                            "  cargo bridge: would remove {} unit directory entries ({})",
                            report.candidate_count,
                            size(&theme, report.candidate_bytes)
                        ),
                        None => println!("  cargo bridge: skipped, bridge target lock held"),
                    }
                    let target = resolve_cargo_target_dir(
                        &cwd,
                        &root,
                        cargo_target_dir.as_deref(),
                        env_cargo_target_dir().as_deref(),
                    );
                    if !target.is_dir() {
                        println!(
                            "  cargo workspace target {}: not present, skipped",
                            target.display()
                        );
                    } else {
                        match prune_workspace_cargo_at(
                            &target,
                            &global,
                            &frontend::rustdep::bridge::bridge_target_root(&root),
                            now,
                            true,
                        ) {
                            Some(report) => println!(
                                "  cargo workspace target {}: would remove {} unit directory entries ({})",
                                target.display(),
                                report.candidate_count,
                                size(&theme, report.candidate_bytes)
                            ),
                            None => println!(
                                "  cargo workspace target {}: skipped, Cargo target lock held or target refused",
                                target.display()
                            ),
                        }
                    }
                    let bridge_base = frontend::rustdep::bridge::bridge_target_base(&root);
                    let cap = policy.pool_target("rust-bridge-target");
                    match prune_bridge_epoch_at(&global, &bridge_base, cap, now, true) {
                        Some(outcome) => report_bridge_epoch(&theme, &outcome, cap, true),
                        None => println!("  cargo bridge epochs: bridge target not present, skipped"),
                    }
                }
                return;
            }
            match cache::prune_lru(
                &frontend::products::products_root(),
                policy.pool_target("products"),
            ) {
                Ok(freed) => println!(
                    "Pruned {} of product files; usage is now {}.",
                    size(&theme, freed),
                    size(&theme, frontend::products::products_usage().1)
                ),
                Err(e) => {
                    eprintln!(
                        "error: cannot prune {}: {e}",
                        frontend::products::products_root().display()
                    );
                    std::process::exit(1);
                }
            }
            let freed_old = frontend::fetch::prune_old_registry_tree();
            if freed_old > 0 {
                println!(
                    "Removed the old registry tree, freeing {}.",
                    size(&theme, freed_old)
                );
            }
            let freed_objects =
                frontend::products::prune_global_objects_lru(policy.pool_target("objects"));
            println!(
                "Pruned {} of product objects; usage is now {}.",
                size(&theme, freed_objects),
                size(&theme, frontend::products::global_objects_usage_bytes())
            );
            let project = cache::project_cache_dir(&root);
            match cache::prune_lru(&project, policy.pool_target("project")) {
                Ok(freed) => println!(
                    "Pruned {} from the project cache; usage is now {}.",
                    size(&theme, freed),
                    size(&theme, cache::project_usage_bytes(&root))
                ),
                Err(e) => {
                    eprintln!("error: cannot prune {}: {e}", project.display());
                    std::process::exit(1);
                }
            }
            let freed_bridge = frontend::rustdep::artifact::prune_bridge_cache(
                &root,
                None,
                Some(policy.pool_target("rust-bridge-target")),
            );
            if freed_bridge > 0 {
                println!(
                    "Pruned {} from the Rust bridge cache.",
                    size(&theme, freed_bridge)
                );
            }
            let freed_wrappers = prune_wrapper_family(&policy);
            if freed_wrappers > 0 {
                println!(
                    "Pruned {} from the generated wrapper stores.",
                    size(&theme, freed_wrappers)
                );
            }
            if projects {
                let candidates = cache::orphaned_project_caches(
                    &global,
                    now,
                    policy.project_grace_secs,
                    Some(&root),
                );
                let sizes: Vec<(PathBuf, u64)> = candidates
                    .iter()
                    .map(|c| {
                        (
                            c.record.root.clone(),
                            cache::dir_usage_bytes(&c.cache_dir),
                        )
                    })
                    .collect();
                let removed = cache::prune_orphaned_project_caches(
                    &global,
                    now,
                    policy.project_grace_secs,
                    Some(&root),
                    false,
                );
                let mut freed_projects = 0u64;
                for candidate in &removed {
                    let bytes = sizes
                        .iter()
                        .find(|(root, _)| *root == candidate.record.root)
                        .map(|(_, bytes)| *bytes)
                        .unwrap_or(0);
                    freed_projects += bytes;
                    println!(
                        "Removed stale project cache {} ({}).",
                        candidate.cache_dir.display(),
                        size(&theme, bytes)
                    );
                }
                if removed.is_empty() {
                    println!("No stale project caches to remove.");
                } else {
                    println!(
                        "Removed {} stale project cache(s), freeing {}.",
                        removed.len(),
                        size(&theme, freed_projects)
                    );
                }
            }
            if cargo {
                let target = resolve_cargo_target_dir(
                    &cwd,
                    &root,
                    cargo_target_dir.as_deref(),
                    env_cargo_target_dir().as_deref(),
                );
                if !target.is_dir() {
                    println!("Cargo target {} not present; skipped.", target.display());
                } else {
                    match prune_workspace_cargo_at(
                        &target,
                        &global,
                        &frontend::rustdep::bridge::bridge_target_root(&root),
                        now,
                        false,
                    ) {
                        Some(report) => {
                            if report.removed_count > 0 || report.freed_bytes > 0 {
                                println!(
                                    "Pruned {} from Cargo target {} ({} unit directories).",
                                    size(&theme, report.freed_bytes),
                                    target.display(),
                                    report.removed_count
                                );
                            } else {
                                println!(
                                    "Cargo target {} already fits the keep-two and grace rules; nothing removed.",
                                    target.display()
                                );
                            }
                        }
                        None => println!(
                            "Cargo target {} skipped: lock held or target refused.",
                            target.display()
                        ),
                    }
                }
                let bridge_base = frontend::rustdep::bridge::bridge_target_base(&root);
                let cap = policy.pool_target("rust-bridge-target");
                match prune_bridge_epoch_at(&global, &bridge_base, cap, now, false) {
                    Some(outcome) => report_bridge_epoch(&theme, &outcome, cap, false),
                    None => println!("Cargo bridge target not present; epoch rotation skipped."),
                }
            }
        }
        cli::args::CacheAction::Gc {
            max_size_mb,
            max_age_days,
            dry_run,
        } => {
            let store = frontend::fetch::store_root();
            let opts = frontend::fetch::StoreGcOptions {
                max_size_bytes: max_size_mb.map(|mb| mb.saturating_mul(1024 * 1024)),
                max_age: max_age_days
                    .map(|days| std::time::Duration::from_secs(days.saturating_mul(24 * 60 * 60))),
                dry_run,
                now: std::time::SystemTime::now(),
            };
            if opts.max_size_bytes.is_none() && opts.max_age.is_none() {
                println!(
                    "No --max-size or --max-age-days given; nothing to evict in {}.",
                    store.display()
                );
                return;
            }
            match frontend::fetch::run_store_gc_at(&store, &opts) {
                Ok(report) => {
                    if report.locked && !dry_run {
                        eprintln!(
                            "error: another store GC holds {}; skipping.",
                            store.join("gc.lock").display()
                        );
                        std::process::exit(1);
                    }
                    if report.locked {
                        println!("  note: a store GC lock is present; this was a dry run");
                    }
                    println!(
                        "{}: {} entr{} ({}), {} skipped as recently modified",
                        if dry_run { "Dry run" } else { "Store GC" },
                        report.entry_count,
                        if report.entry_count == 1 { "y" } else { "ies" },
                        size(&theme, report.total_bytes),
                        report.skipped_recent
                    );
                    for victim in &report.victims {
                        let age_secs = cache::unix_now_secs().saturating_sub(victim.last_used_secs);
                        println!(
                            "  {} {} {} ({}, last used {}s ago)",
                            if dry_run { "would remove" } else { "remove" },
                            victim.kind,
                            victim.id,
                            size(&theme, victim.bytes),
                            age_secs
                        );
                    }
                    if report.victims.is_empty() {
                        println!("  nothing to evict");
                    }
                    println!(
                        "  {} {} of {} (store would be {} afterwards)",
                        if dry_run { "would free" } else { "freed" },
                        size(
                            &theme,
                            if dry_run {
                                report.victim_bytes
                            } else {
                                report.removed_bytes
                            }
                        ),
                        report.victims.len(),
                        size(&theme, report.projected_bytes)
                    );
                    if report.over_cap_after {
                        println!(
                            "  note: store still over --max-size after eviction (recently modified entries are never evicted)"
                        );
                    }
                }
                Err(e) => {
                    eprintln!("error: cannot gc {}: {e}", store.display());
                    std::process::exit(1);
                }
            }
        }
        cli::args::CacheAction::Verify { dry_run } => {
            let opts = frontend::fetch::StoreVerifyOptions {
                dry_run,
                now: std::time::SystemTime::now(),
            };
            let report = frontend::fetch::verify_store(&opts);
            if report.locked && !dry_run {
                println!("  note: a store GC lock is present; quarantine moves skipped");
            }
            println!(
                "cas: {} checked, {} corrupt",
                report.cas_checked,
                report.cas_corrupt.len()
            );
            for hash in &report.cas_corrupt {
                println!("  corrupt cas chunk {hash}");
            }
            println!(
                "pkgs: {} checked, {} corrupt",
                report.pkgs_checked,
                report.pkgs_corrupt.len()
            );
            for name in &report.pkgs_corrupt {
                println!("  corrupt pkg {name}");
            }
            println!(
                "objects: {} checked ({} magic-only, no sidecar hash), {} corrupt",
                report.objects_checked,
                report.objects_magic_only,
                report.objects_corrupt.len()
            );
            for name in &report.objects_corrupt {
                println!("  corrupt object {name}");
            }
            println!("{} skipped as recently modified", report.skipped_recent);
            for dest in &report.quarantined {
                println!("  quarantined to {}", dest.display());
            }
            if report.corrupt_total() > 0 {
                if dry_run {
                    println!("Dry run: corrupt entries left in place.");
                } else if report.locked {
                    println!("Corrupt entries reported but not quarantined (store GC lock held).");
                } else {
                    println!(
                        "Corrupt entries quarantined under {}.",
                        report.quarantine_dir.display()
                    );
                }
                std::process::exit(1);
            }
            println!("Store verified: no corruption found.");
        }
        cli::args::CacheAction::Status { json, reconcile } => {
            let global = cache::global_cache_dir();
            let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            let root = frontend::project::find_project_root(&cwd).unwrap_or(cwd);
            let now = cache::unix_now_secs();
            let policy = CachePolicy::from_env_for_dir(&global);
            cache::register_project(&global, &root, None, now);
            let (usage, source, generated) = cache::global_cache_usage_cached(
                &global,
                reconcile,
                policy.snapshot_ttl_secs,
                now,
            );
            let store_root = frontend::fetch::store_root();
            let products = usage
                .buckets
                .get(frontend::products::PRODUCTS_DIR)
                .cloned()
                .unwrap_or_default();
            let objects = usage
                .buckets
                .get(frontend::products::GLOBAL_OBJECTS_DIR)
                .map(|b| b.object_bytes)
                .unwrap_or(0);
            let bridge = frontend::rustdep::bridge::bridge_target_root(&root);
            let wrappers = frontend::rustdep::rustdoc::wrappers_root();
            let surfaces = frontend::rustdep::surface::surfaces_root();
            let builds = frontend::rustdep::build_layout::builds_root();
            let project = cache::project_cache_dir(&root);
            let project_bytes = cache::project_usage_bytes(&root);
            let records = cache::read_project_registry(&global);
            let candidates = cache::orphaned_project_caches(
                &global,
                now,
                policy.project_grace_secs,
                Some(&root),
            );
            if json {
                let total_bucket_bytes: u64 =
                    usage.buckets.values().map(|b| b.all_bytes).sum();
                let mut buckets = String::new();
                for (name, bucket) in &usage.buckets {
                    if !buckets.is_empty() {
                        buckets.push(',');
                    }
                    buckets.push_str(&format!(
                        "\"{}\":{{\"all_bytes\":{},\"bin_bytes\":{},\"object_bytes\":{},\"product_files\":{},\"product_bytes\":{}}}",
                        json_escape(name),
                        bucket.all_bytes,
                        bucket.bin_bytes,
                        bucket.object_bytes,
                        bucket.product_files,
                        bucket.product_bytes
                    ));
                }
                let mut projects = String::new();
                for record in &records {
                    if !projects.is_empty() {
                        projects.push(',');
                    }
                    let stale = candidates.iter().any(|c| c.record.root == record.root);
                    projects.push_str(&format!(
                        "{{\"root\":\"{}\",\"last_seen_secs\":{},\"known_bytes\":{},\"stale_candidate\":{}}}",
                        json_escape(&record.root.to_string_lossy()),
                        record.last_seen_secs,
                        record.known_bytes,
                        stale
                    ));
                }
                let mut stale = String::new();
                for candidate in &candidates {
                    if !stale.is_empty() {
                        stale.push(',');
                    }
                    stale.push_str(&format!(
                        "{{\"root\":\"{}\",\"cache\":\"{}\",\"last_seen_secs\":{},\"known_bytes\":{}}}",
                        json_escape(&candidate.record.root.to_string_lossy()),
                        json_escape(&candidate.cache_dir.to_string_lossy()),
                        candidate.record.last_seen_secs,
                        candidate.record.known_bytes
                    ));
                }
                let free_json = match policy.free_bytes {
                    Some(free) => free.to_string(),
                    None => "null".to_string(),
                };
                println!(
                    "{{\"global_cache_dir\":\"{}\",\"bin_bytes\":{},\"bucket_bytes\":{},\"free_bytes\":{},\"free_floor_bytes\":{},\"global_budget_bytes\":{},\"low_watermark_bytes\":{},\"high_watermark_bytes\":{},\"effective_global_budget_bytes\":{},\"store_budget_bytes\":{},\"project_budget_bytes\":{},\"auto_gc_enabled\":{},\"needs_gc\":{},\"under_free_floor\":{},\"snapshot\":{{\"source\":\"{}\",\"generated_at_secs\":{},\"age_secs\":{}}},\"buckets\":{{{}}},\"pools\":{{\"store\":{{\"path\":\"{}\",\"bytes\":{}}},\"products\":{{\"bytes\":{},\"files\":{},\"target_bytes\":{}}},\"objects\":{{\"bytes\":{},\"target_bytes\":{}}},\"bridge\":{{\"path\":\"{}\",\"bytes\":{},\"target_bytes\":{}}},\"wrappers\":{{\"path\":\"{}\",\"bytes\":{},\"target_bytes\":{}}},\"surfaces\":{{\"path\":\"{}\",\"bytes\":{},\"target_bytes\":{}}},\"builds\":{{\"path\":\"{}\",\"bytes\":{},\"target_bytes\":{}}},\"project\":{{\"root\":\"{}\",\"cache\":\"{}\",\"bytes\":{},\"target_bytes\":{}}}}},\"projects\":[{}],\"stale_project_caches\":[{}]}}",
                    json_escape(&global.to_string_lossy()),
                    usage.bin_bytes,
                    total_bucket_bytes,
                    free_json,
                    policy.free_floor_bytes,
                    policy.global_budget_bytes,
                    policy.low_watermark_bytes,
                    policy.high_watermark_bytes,
                    policy.effective_global_budget(),
                    policy.store_budget_bytes,
                    policy.project_budget_bytes,
                    policy.auto_gc_enabled,
                    policy.needs_gc(total_bucket_bytes),
                    policy.under_free_floor(),
                    match source {
                        SnapshotSource::Snapshot => "snapshot",
                        SnapshotSource::Scan => "scan",
                    },
                    generated,
                    now.saturating_sub(generated),
                    buckets,
                    json_escape(&store_root.to_string_lossy()),
                    bucket_all(&usage, &global, &store_root),
                    products.product_bytes,
                    products.product_files,
                    policy.pool_target("products"),
                    objects,
                    policy.pool_target("objects"),
                    json_escape(&bridge.to_string_lossy()),
                    bucket_all(&usage, &global, &bridge),
                    policy.pool_target("rust-bridge-target"),
                    json_escape(&wrappers.to_string_lossy()),
                    bucket_all(&usage, &global, &wrappers),
                    policy.pool_target("bridge-wrappers"),
                    json_escape(&surfaces.to_string_lossy()),
                    bucket_all(&usage, &global, &surfaces),
                    policy.pool_target("bridge-surfaces"),
                    json_escape(&builds.to_string_lossy()),
                    bucket_all(&usage, &global, &builds),
                    policy.pool_target("bridge-builds"),
                    json_escape(&root.to_string_lossy()),
                    json_escape(&project.to_string_lossy()),
                    project_bytes,
                    policy.pool_target("project"),
                    projects,
                    stale,
                );
                return;
            }
            row(
                &theme,
                "global",
                &size(&theme, usage.bin_bytes),
                &global.display().to_string(),
            );
            row(
                &theme,
                "store",
                &size(&theme, bucket_all(&usage, &global, &store_root)),
                &store_root.display().to_string(),
            );
            row(
                &theme,
                "products",
                &size(&theme, products.product_bytes),
                &format!(
                    "{} files",
                    cli::term::human_count(products.product_files as u64)
                ),
            );
            row(&theme, "objects", &size(&theme, objects), "");
            row(
                &theme,
                "bridge",
                &size(&theme, bucket_all(&usage, &global, &bridge)),
                &bridge.display().to_string(),
            );
            row(
                &theme,
                "wrappers",
                &size(&theme, bucket_all(&usage, &global, &wrappers)),
                &wrappers.display().to_string(),
            );
            row(
                &theme,
                "surfaces",
                &size(&theme, bucket_all(&usage, &global, &surfaces)),
                &surfaces.display().to_string(),
            );
            row(
                &theme,
                "builds",
                &size(&theme, bucket_all(&usage, &global, &builds)),
                &builds.display().to_string(),
            );
            row(
                &theme,
                "project",
                &size(&theme, project_bytes),
                &project.display().to_string(),
            );
            row(
                &theme,
                "budget",
                &size(&theme, policy.high_watermark_bytes),
                &format!(
                    "low {} effective {}",
                    size(&theme, policy.low_watermark_bytes),
                    size(&theme, policy.effective_global_budget())
                ),
            );
            let free_text = match policy.free_bytes {
                Some(free) => size(&theme, free),
                None => "unknown".to_string(),
            };
            row(
                &theme,
                "free",
                &free_text,
                &format!("floor {}", size(&theme, policy.free_floor_bytes)),
            );
            row(
                &theme,
                "projects",
                &records.len().to_string(),
                &format!("{} stale candidate(s)", candidates.len()),
            );
            row(
                &theme,
                "source",
                match source {
                    SnapshotSource::Snapshot => "snapshot",
                    SnapshotSource::Scan => "scan",
                },
                &format!(
                    "snapshot {}s old",
                    now.saturating_sub(generated)
                ),
            );
        }
    }
}

pub(super) fn run_clean(package: Option<String>) {
    let cwd = std::env::current_dir().unwrap_or_else(|e| {
        eprintln!("error: cannot read working directory: {e}");
        std::process::exit(1);
    });
    let root = if let Some(pkg) = package.as_deref() {
        let ws_root = match frontend::project::find_workspace_root_strict(&cwd) {
            Some(r) => r,
            None => {
                eprintln!("error: no workspace found");
                std::process::exit(1);
            }
        };
        match cli::resolve_member(&ws_root, pkg) {
            Ok((dir, _)) => dir,
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
    } else {
        frontend::project::find_project_root(&cwd).unwrap_or(cwd)
    };
    let cache_dir = cache::project_cache_dir(&root);
    match cache::clean_dir(&cache_dir) {
        Ok(freed) => {
            cache::register_project(
                &cache::global_cache_dir(),
                &root,
                Some(0),
                cache::unix_now_secs(),
            );
            println!(
                "Cleaned {}, freeing {}.",
                cache_dir.display(),
                size(&AuraTheme::active(), freed)
            );
        }
        Err(e) => {
            eprintln!("error: cannot clean {}: {e}", cache_dir.display());
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        json_escape, prune_bridge_epoch_at, prune_workspace_cargo_at, prune_wrapper_family_at,
        resolve_cargo_target_dir, run_completion_gc,
    };
    use frontend::cache::CachePolicy;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime};

    #[test]
    fn json_escape_handles_quotes_and_controls() {
        assert_eq!(json_escape("a\"b\\c"), "a\\\"b\\\\c");
        assert_eq!(json_escape("x\n\t"), "x\\n\\t");
        assert_eq!(json_escape("plain"), "plain");
    }

    fn tiny_policy() -> CachePolicy {
        CachePolicy::resolve(100_000, 1024, 1024, None, None, None)
    }

    fn timed_file(path: &Path, bytes: usize, modified: SystemTime) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, vec![b'x'; bytes]).unwrap();
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_accessed(modified).set_modified(modified))
            .unwrap();
    }

    #[test]
    fn prune_wrapper_family_at_uses_single_pass_policy_and_leases() {
        let global = crate::scratch::dir("cli-cache-prune-family");
        let now = SystemTime::now();
        let now_secs = frontend::cache::unix_now_secs();
        let policy = tiny_policy();
        let wrappers_keep = policy.pool_target("bridge-wrappers");
        let surfaces_keep = policy.pool_target("bridge-surfaces");
        assert!(
            wrappers_keep >= 1000 && surfaces_keep >= 1000,
            "pool targets too small for fixtures: wrappers {wrappers_keep}, surfaces {surfaces_keep}"
        );
        let protected_bytes = (wrappers_keep / 4 + 100) as usize;
        let unprotected_bytes = (wrappers_keep + 100) as usize;
        let surface_bytes = (surfaces_keep + 100) as usize;
        let protected = global.join("bridge-wrappers").join("protected-old");
        let unprotected = global.join("bridge-wrappers").join("unprotected-old");
        let surface = global.join("bridge-surfaces").join("old-surface");
        timed_file(
            &protected.join("probe.rnx"),
            protected_bytes,
            now - Duration::from_secs(3 * 24 * 60 * 60),
        );
        timed_file(
            &unprotected.join("probe.rnx"),
            unprotected_bytes,
            now - Duration::from_secs(2 * 24 * 60 * 60),
        );
        timed_file(
            &surface.join("probe.rnx"),
            surface_bytes,
            now - Duration::from_secs(2 * 24 * 60 * 60),
        );
        assert!(frontend::cache_gc::write_lease_file(
            &frontend::cache_gc::lease_dir(global.as_ref()),
            "manual-prune",
            &["protected-old".to_string()],
            now_secs + 3600,
        ));
        let freed = prune_wrapper_family_at(&policy, global.as_ref(), now_secs);
        assert_eq!(freed, (unprotected_bytes + surface_bytes) as u64);
        assert!(protected.exists());
        assert!(!unprotected.exists());
        assert!(!surface.exists());

        let second = prune_wrapper_family_at(&policy, global.as_ref(), now_secs);
        assert_eq!(second, 0);
        assert!(protected.exists());
    }

    #[test]
    fn completion_gc_prunes_wrappers_or_respects_opt_out() {
        let policy = tiny_policy();
        let keep = policy.pool_target("bridge-wrappers");
        assert!(keep >= 1000, "bridge-wrappers pool target too small: {keep}");
        let old_bytes = (keep + 100) as usize;
        let enabled_global = crate::scratch::dir("cli-completion-enabled");
        let enabled_old = enabled_global.join("bridge-wrappers").join("old");
        timed_file(
            &enabled_old.join("probe.rnx"),
            old_bytes,
            SystemTime::now() - Duration::from_secs(2 * 24 * 60 * 60),
        );
        run_completion_gc(enabled_global.as_ref(), &[], &policy);
        assert!(!enabled_old.exists());
        run_completion_gc(enabled_global.as_ref(), &[], &policy);
        assert!(!enabled_old.exists());

        let disabled_global = crate::scratch::dir("cli-completion-disabled");
        let disabled_old = disabled_global.join("bridge-wrappers").join("old");
        timed_file(
            &disabled_old.join("probe.rnx"),
            old_bytes,
            SystemTime::now() - Duration::from_secs(2 * 24 * 60 * 60),
        );
        let mut disabled_policy = tiny_policy();
        disabled_policy.auto_gc_enabled = false;
        run_completion_gc(disabled_global.as_ref(), &[], &disabled_policy);
        assert!(disabled_old.exists());
    }

    #[test]
    fn cargo_target_dir_resolution_prefers_explicit_env_then_workspace() {
        let root = crate::scratch::dir("cli-cargo-target-resolve");
        std::fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = []\n").unwrap();
        let deep = root.join("crates").join("cli").join("src");
        std::fs::create_dir_all(&deep).unwrap();
        let fallback = PathBuf::from("/elsewhere/project");
        assert_eq!(
            resolve_cargo_target_dir(&deep, &fallback, None, None),
            root.join("target")
        );
        assert_eq!(
            resolve_cargo_target_dir(
                &deep,
                &fallback,
                Some(Path::new("/explicit/target")),
                Some(Path::new("env-target")),
            ),
            PathBuf::from("/explicit/target")
        );
        assert_eq!(
            resolve_cargo_target_dir(&deep, &fallback, None, Some(Path::new("env-target"))),
            deep.join("env-target")
        );
        let plain = crate::scratch::dir("cli-cargo-target-fallback");
        assert_eq!(
            resolve_cargo_target_dir(plain.as_ref(), plain.as_ref(), None, None),
            plain.join("target")
        );
    }

    #[test]
    fn workspace_cargo_prune_dry_run_lease_and_real_run_use_temp_target_only() {
        let global = crate::scratch::dir("cli-workspace-cargo-global");
        let ws = crate::scratch::dir("cli-workspace-cargo-target");
        let target = ws.join("target");
        let profile = target.join("debug");
        let now = SystemTime::now();
        let now_secs = frontend::cache::unix_now_secs();
        for (hash, age) in [
            ("hash-oldest", 200_000),
            ("hash-old", 190_000),
            ("hash-mid", 180_000),
            ("hash-newest", 10),
        ] {
            timed_file(
                &profile
                    .join("build")
                    .join("serde")
                    .join(hash)
                    .join("out")
                    .join("lib.rlib"),
                7,
                now - Duration::from_secs(age),
            );
        }
        timed_file(
            &profile
                .join("build")
                .join("wgpu")
                .join("only-old")
                .join("out")
                .join("lib.rlib"),
            7,
            now - Duration::from_secs(200_000),
        );
        let bridge = global.join("rust-bridge-target");
        assert!(prune_workspace_cargo_at(&bridge, global.as_ref(), &bridge, now_secs, false).is_none());

        let leases = frontend::cache_gc::lease_dir(global.as_ref());
        assert!(frontend::cache_gc::write_lease_file(
            &leases,
            "manual",
            &["hash-oldest".to_string()],
            now_secs + 3600,
        ));
        let dry = prune_workspace_cargo_at(&target, global.as_ref(), &bridge, now_secs, true).unwrap();
        assert_eq!(dry.candidate_count, 1);
        assert_eq!(dry.removed_count, 0);
        assert!(profile.join("build").join("serde").join("hash-oldest").is_dir());
        std::fs::remove_file(leases.join("manual.lease")).unwrap();

        let dry = prune_workspace_cargo_at(&target, global.as_ref(), &bridge, now_secs, true).unwrap();
        assert_eq!(dry.candidate_count, 2);
        let report =
            prune_workspace_cargo_at(&target, global.as_ref(), &bridge, now_secs, false).unwrap();
        assert_eq!(report.removed_count, 2);
        assert_eq!(report.freed_bytes, report.candidate_bytes);
        assert!(!profile.join("build").join("serde").join("hash-oldest").exists());
        assert!(!profile.join("build").join("serde").join("hash-old").exists());
        assert!(profile.join("build").join("serde").join("hash-mid").join("out").join("lib.rlib").is_file());
        assert!(profile.join("build").join("serde").join("hash-newest").join("out").join("lib.rlib").is_file());
        assert!(profile.join("build").join("wgpu").join("only-old").join("out").join("lib.rlib").is_file());
        assert!(target.join(".cargo-lock").is_file());
    }

    #[test]
    fn bridge_epoch_prune_rotates_when_idle_over_cap_and_sweeps_dead_epochs() {
        let global = crate::scratch::dir("cli-bridge-epoch-global");
        let dir = crate::scratch::dir("cli-bridge-epoch");
        let base = dir.path().join("rust-bridge-target");
        let now_secs = 1_000_000u64;
        let old = SystemTime::UNIX_EPOCH + Duration::from_secs(now_secs - 200_000);
        timed_file(&base.join("epoch-1").join("payload.bin"), 100, old);
        timed_file(&base.join("epoch-1").join(".bridge-build.lock"), 0, old);
        std::fs::write(frontend::cache_gc::bridge_epoch_marker(&base), b"epoch-1\n").unwrap();

        let leases = frontend::cache_gc::lease_dir(global.as_ref());
        assert!(frontend::cache_gc::write_lease_file(
            &leases,
            "live",
            &["aaaaaaaaaaaaaaaaaaaa".to_string()],
            now_secs + 3600,
        ));
        let blocked = prune_bridge_epoch_at(global.as_ref(), &base, 10, now_secs, false).unwrap();
        assert!(blocked.live_leases && !blocked.over_cap && blocked.rotated_to.is_none());
        assert_eq!(frontend::cache_gc::read_bridge_epoch(&base).as_deref(), Some("epoch-1"));
        assert!(base.join("epoch-1").join("payload.bin").is_file());
        std::fs::remove_file(leases.join("live.lease")).unwrap();

        let dry = prune_bridge_epoch_at(global.as_ref(), &base, 10, now_secs, true).unwrap();
        assert!(dry.over_cap && dry.rotated_to.is_none() && dry.current_bytes == 100);
        assert_eq!(frontend::cache_gc::read_bridge_epoch(&base).as_deref(), Some("epoch-1"));

        let outcome = prune_bridge_epoch_at(global.as_ref(), &base, 10, now_secs, false).unwrap();
        assert_eq!(outcome.rotated_to, Some(base.join("epoch-2")));
        assert_eq!(frontend::cache_gc::read_bridge_epoch(&base).as_deref(), Some("epoch-2"));
        assert_eq!(outcome.swept_count, 1);
        assert_eq!(outcome.swept_bytes, 100);
        assert!(!base.join("epoch-1").exists());
        assert!(base.join("epoch-2").is_dir());
    }

    #[test]
    fn bridge_epoch_prune_rotates_despite_own_process_lease() {
        let global = crate::scratch::dir("cli-bridge-epoch-own-global");
        let dir = crate::scratch::dir("cli-bridge-epoch-own");
        let base = dir.path().join("rust-bridge-target");
        let now_secs = 1_000_000u64;
        let old = SystemTime::UNIX_EPOCH + Duration::from_secs(now_secs - 200_000);
        timed_file(&base.join("epoch-1").join("payload.bin"), 100, old);
        timed_file(&base.join("epoch-1").join(".bridge-build.lock"), 0, old);
        std::fs::write(frontend::cache_gc::bridge_epoch_marker(&base), b"epoch-1\n").unwrap();

        let leases = frontend::cache_gc::lease_dir(global.as_ref());
        let own_name = format!("build-{}-0", std::process::id());
        assert!(frontend::cache_gc::write_lease_file(
            &leases,
            &own_name,
            &["aaaaaaaaaaaaaaaaaaaa".to_string()],
            now_secs + 3600,
        ));
        let outcome = prune_bridge_epoch_at(global.as_ref(), &base, 10, now_secs, false).unwrap();
        assert!(!outcome.live_leases);
        assert_eq!(outcome.rotated_to, Some(base.join("epoch-2")));
        assert!(!base.join("epoch-1").exists());
        assert!(base.join("epoch-2").is_dir());
    }
}

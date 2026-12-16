use frontend::capabilities::{Capability, grant_covers};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Grant {
    capability: Capability,
    package: String,
    source: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PackageInput {
    name: String,
    derived_source: String,
    derived: Vec<Capability>,
    grants: Vec<Grant>,
    invalid_grants: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
struct GrantRow {
    capability: String,
    tier: String,
    package: String,
    source: String,
}

#[derive(Debug, Clone, Serialize)]
struct RequirementRow {
    capability: String,
    tier: String,
    covered: bool,
    covered_by: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct PackageReport {
    name: String,
    derived_source: String,
    requirements: Vec<RequirementRow>,
    grants: Vec<GrantRow>,
    invalid_grants: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
struct Summary {
    packages: usize,
    requirements: usize,
    covered: usize,
    missing: usize,
}

#[derive(Debug, Clone, Serialize)]
struct Report {
    packages: Vec<PackageReport>,
    summary: Summary,
}

fn parse_grants(package: &str, source: &str, values: &[String], invalid: &mut Vec<String>) -> Vec<Grant> {
    let mut out = Vec::new();
    for value in values {
        match Capability::from_str(value) {
            Ok(capability) => out.push(Grant {
                capability,
                package: package.to_string(),
                source: source.to_string(),
            }),
            Err(_) => invalid.push(value.clone()),
        }
    }
    out
}

fn dedup_sorted_grants(grants: &[Grant]) -> Vec<GrantRow> {
    let mut rows: Vec<GrantRow> = grants
        .iter()
        .map(|g| GrantRow {
            capability: g.capability.to_string(),
            tier: g.capability.tier().to_string(),
            package: g.package.clone(),
            source: g.source.clone(),
        })
        .collect();
    rows.sort_by(|a, b| {
        a.capability
            .cmp(&b.capability)
            .then(a.source.cmp(&b.source))
            .then(a.package.cmp(&b.package))
    });
    rows.dedup_by(|a, b| a.capability == b.capability && a.source == b.source && a.package == b.package);
    rows
}

fn grant_bucket(cap: &Capability) -> usize {
    // grant_covers only matches within one variant, so a same-kind bucket
    // scan returns the same first covering grant as a full pool scan.
    match cap {
        Capability::FsRead(_) => 0,
        Capability::FsWrite(_) => 1,
        Capability::NetHttp(_) => 2,
        Capability::NetWs(_) => 3,
        Capability::NetConnect(_) => 4,
        Capability::NetListen(_) => 5,
        Capability::EnvRead(_) => 6,
        Capability::ProcessSpawn(_) => 7,
        Capability::Cffi(_) => 8,
        _ => 9,
    }
}

fn build_report(packages: Vec<PackageInput>, project_grants: &[Grant]) -> Report {
    let mut reports = Vec::new();
    let mut covered_total = 0usize;
    let mut missing_total = 0usize;
    for mut input in packages {
        let mut pool: Vec<&Grant> = input.grants.iter().collect();
        pool.extend(project_grants.iter());
        let mut buckets: Vec<Vec<&Grant>> = (0..10).map(|_| Vec::new()).collect();
        for grant in &pool {
            buckets[grant_bucket(&grant.capability)].push(grant);
        }
        let mut derived = std::mem::take(&mut input.derived);
        derived.sort_by_key(|c| c.to_string());
        derived.dedup();
        let mut requirements = Vec::new();
        for req in &derived {
            let covering = buckets[grant_bucket(req)]
                .iter()
                .find(|g| grant_covers(&g.capability, req));
            let covered = covering.is_some();
            if covered {
                covered_total += 1;
            } else {
                missing_total += 1;
            }
            requirements.push(RequirementRow {
                capability: req.to_string(),
                tier: req.tier().to_string(),
                covered,
                covered_by: covering.map(|g| format!("{} ({}: {})", g.capability, g.package, g.source)),
            });
        }
        reports.push(PackageReport {
            name: input.name.clone(),
            derived_source: input.derived_source.clone(),
            requirements,
            grants: dedup_sorted_grants(&input.grants),
            invalid_grants: input.invalid_grants.clone(),
        });
    }
    let total: usize = reports.iter().map(|p| p.requirements.len()).sum();
    Report {
        summary: Summary {
            packages: reports.len(),
            requirements: total,
            covered: covered_total,
            missing: missing_total,
        },
        packages: reports,
    }
}

impl Report {
    fn render_text(&self) -> String {
        let mut out = String::new();
        for package in &self.packages {
            out.push_str(&format!("PACKAGE {}\n", package.name));
            if package.derived_source == "unavailable" {
                out.push_str("  derived: unavailable (package is not present locally)\n");
            } else if package.requirements.is_empty() {
                out.push_str("  derived: none\n");
            } else {
                out.push_str("  derived:\n");
                for req in &package.requirements {
                    let verdict = if req.covered { "covered" } else { "missing" };
                    match &req.covered_by {
                        Some(by) => out.push_str(&format!(
                            "    {}  {}  {} by {}\n",
                            req.capability, req.tier, verdict, by
                        )),
                        None => out.push_str(&format!(
                            "    {}  {}  {}\n",
                            req.capability, req.tier, verdict
                        )),
                    }
                }
            }
            if package.grants.is_empty() {
                out.push_str("  grants: none\n");
            } else {
                out.push_str("  grants:\n");
                for grant in &package.grants {
                    out.push_str(&format!(
                        "    {}  {}  {}\n",
                        grant.capability, grant.tier, grant.source
                    ));
                }
            }
            for bad in &package.invalid_grants {
                out.push_str(&format!("  invalid grant: {bad}\n"));
            }
        }
        out.push_str(&format!(
            "SUMMARY packages={} requirements={} covered={} missing={}\n",
            self.summary.packages, self.summary.requirements, self.summary.covered, self.summary.missing
        ));
        out
    }

    fn render_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }
}

fn derived_for_package(dir: &Path) -> Result<Vec<Capability>, diagnostics::Diagnostic> {
    let analysis = frontend::security::analyze_dep_dir(dir)?;
    let prefix = dir.to_string_lossy().replace('\\', "/");
    let mut caps: BTreeSet<Capability> = BTreeSet::new();
    for trace in &analysis.traces {
        let touches = trace.nodes.iter().any(|n| {
            let file = n.file.replace('\\', "/");
            file == prefix || file.starts_with(&format!("{prefix}/"))
        });
        if touches {
            caps.insert(trace.capability.clone());
        }
    }
    Ok(caps.into_iter().collect())
}

fn config_grants(cfg: &frontend::project::ProjectConfig) -> (Vec<Grant>, Vec<String>) {
    let values: Vec<String> = cfg
        .permissions
        .as_ref()
        .map(|decls| decls.iter().map(|d| d.perm.clone()).collect())
        .unwrap_or_default();
    let mut invalid = Vec::new();
    let grants = parse_grants(&cfg.name, "project.config", &values, &mut invalid);
    (grants, invalid)
}

fn collect_local_packages(
    root: &Path,
    root_cfg: Arc<frontend::project::ProjectConfig>,
) -> BTreeMap<String, (PathBuf, Arc<frontend::project::ProjectConfig>)> {
    let mut packages: BTreeMap<String, (PathBuf, Arc<frontend::project::ProjectConfig>)> = BTreeMap::new();
    let mut visited: BTreeSet<PathBuf> = BTreeSet::new();
    let mut queue: Vec<(PathBuf, Arc<frontend::project::ProjectConfig>)> = Vec::new();
    let root_canon = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    visited.insert(root_canon.clone());
    packages.insert(root_cfg.name.clone(), (root.to_path_buf(), root_cfg.clone()));
    queue.push((root.to_path_buf(), root_cfg));
    if let Some(ws_root) = frontend::project::find_workspace_root_strict(root) {
        if let Ok(Some(manifest)) = frontend::project::load_manifest(&ws_root)
            && let Some(ws) = &manifest.workspace
            && let Ok(members) = frontend::project::resolve_workspace_members(&ws_root, ws)
        {
            for (name, (dir, cfg)) in members {
                let canon = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
                if visited.insert(canon) && !packages.contains_key(&name) {
                    packages.insert(name, (dir.clone(), cfg.clone()));
                    queue.push((dir, cfg));
                }
            }
        }
    }
    let mut index = 0;
    while index < queue.len() {
        let (dir, cfg) = queue[index].clone();
        index += 1;
        for (name, spec) in &cfg.dependencies {
            let candidate = match spec {
                frontend::project::DependencySpec::Path { path, .. } => Some(dir.join(path)),
                frontend::project::DependencySpec::Git { .. } => {
                    let scope_root = frontend::project::find_workspace_root(&dir).unwrap_or_else(|| dir.clone());
                    let vendor = scope_root.join(".vendor").join(name);
                    vendor.join(frontend::project::MANIFEST_FILE).is_file().then_some(vendor)
                }
                _ => None,
            };
            let Some(candidate) = candidate else { continue };
            let canon = std::fs::canonicalize(&candidate).unwrap_or_else(|_| candidate.clone());
            if !visited.insert(canon) {
                continue;
            }
            let Ok(Some(dep_cfg)) = frontend::project::ProjectConfig::load_from_dir(&candidate) else {
                continue;
            };
            if packages.contains_key(&dep_cfg.name) {
                continue;
            }
            packages.insert(dep_cfg.name.clone(), (candidate.clone(), dep_cfg.clone()));
            queue.push((candidate, dep_cfg));
        }
    }
    packages
}

pub(super) fn run_permissions(path: Option<PathBuf>, json: bool) {
    let start = match path {
        Some(p) => p,
        None => match std::env::current_dir() {
            Ok(d) => d,
            Err(e) => {
                eprintln!("error: cannot read working directory: {e}");
                std::process::exit(1);
            }
        },
    };
    let Some(root) = frontend::project::find_project_root(&start) else {
        eprintln!("error: no Project.config found from `{}`", start.display());
        std::process::exit(1);
    };
    let root_cfg = match frontend::project::ProjectConfig::load_from_dir(&root) {
        Ok(Some(cfg)) => cfg,
        Ok(None) => {
            eprintln!("error: no Project.config found in `{}`", root.display());
            std::process::exit(1);
        }
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    };
    let boundary = frontend::project::find_workspace_root(&root).unwrap_or_else(|| root.clone());
    let lock = match frontend::deplock::ProjectDepLock::load(&boundary) {
        Ok(lock) => lock,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    };
    let local = collect_local_packages(&root, root_cfg.clone());
    let locked: BTreeMap<&str, &frontend::deplock::LockedPackage> = match &lock {
        Some(l) => l.packages.iter().map(|p| (p.name.as_str(), p)).collect(),
        None => BTreeMap::new(),
    };
    let (project_grants, _) = config_grants(&root_cfg);
    let mut inputs: Vec<PackageInput> = Vec::new();
    for (name, (dir, cfg)) in &local {
        let derived = match derived_for_package(dir) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        };
        let (mut grants, mut invalid) = config_grants(cfg);
        if let Some(entry) = locked.get(name.as_str()) {
            grants.extend(parse_grants(name, "deplock", &entry.effective_requires, &mut invalid));
        }
        inputs.push(PackageInput {
            name: name.clone(),
            derived_source: "analyzer".to_string(),
            derived,
            grants,
            invalid_grants: invalid,
        });
    }
    for (name, entry) in &locked {
        if local.contains_key(*name) {
            continue;
        }
        let mut invalid = Vec::new();
        let grants = parse_grants(name, "deplock", &entry.effective_requires, &mut invalid);
        inputs.push(PackageInput {
            name: (*name).to_string(),
            derived_source: "unavailable".to_string(),
            derived: Vec::new(),
            grants,
            invalid_grants: invalid,
        });
    }
    inputs.sort_by(|a, b| a.name.cmp(&b.name));
    let report = build_report(inputs, &project_grants);
    if json {
        match report.render_json() {
            Ok(text) => println!("{text}"),
            Err(e) => {
                eprintln!("error: cannot encode permissions report: {e}");
                std::process::exit(1);
            }
        }
    } else {
        print!("{}", report.render_text());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cap(s: &str) -> Capability {
        Capability::from_str(s).unwrap()
    }

    fn grant(s: &str, source: &str) -> Grant {
        Grant {
            capability: cap(s),
            package: "app".to_string(),
            source: source.to_string(),
        }
    }

    fn sample() -> Report {
        build_report(
            vec![PackageInput {
                name: "app".to_string(),
                derived_source: "analyzer".to_string(),
                derived: vec![
                    cap("fs:read:/data/x.txt"),
                    cap("fs:delegated"),
                    cap("net:http:https://example.com/a"),
                ],
                grants: vec![
                    grant("fs:read:/data/**", "project.config"),
                    grant("term:write", "deplock"),
                ],
                invalid_grants: vec!["bogus:cap".to_string()],
            }],
            &[],
        )
    }

    #[test]
    fn permissions_dir_grant_covers_exact_file() {
        let report = sample();
        let reqs = &report.packages[0].requirements;
        let exact = reqs.iter().find(|r| r.capability == "fs:read:/data/x.txt").unwrap();
        assert!(exact.covered, "{exact:?}");
        assert_eq!(exact.tier, "ambient");
        assert_eq!(exact.covered_by.as_deref(), Some("fs:read:/data/** (app: project.config)"));
    }

    #[test]
    fn permissions_delegated_requirement_is_missing_without_delegated_grant() {
        let report = sample();
        let reqs = &report.packages[0].requirements;
        let delegated = reqs.iter().find(|r| r.capability == "fs:delegated").unwrap();
        assert!(!delegated.covered, "{delegated:?}");
        assert_eq!(delegated.tier, "delegated");
        assert_eq!(delegated.covered_by, None);
    }

    #[test]
    fn permissions_missing_and_summary_counts() {
        let report = sample();
        assert_eq!(report.summary.packages, 1);
        assert_eq!(report.summary.requirements, 3);
        assert_eq!(report.summary.covered, 1);
        assert_eq!(report.summary.missing, 2);
        let text = report.render_text();
        assert!(text.contains("PACKAGE app"), "{text}");
        assert!(text.contains("fs:read:/data/x.txt  ambient  covered by fs:read:/data/** (app: project.config)"), "{text}");
        assert!(text.contains("invalid grant: bogus:cap"), "{text}");
        assert!(text.contains("SUMMARY packages=1 requirements=3 covered=1 missing=2"), "{text}");
    }

    #[test]
    fn permissions_project_grants_cover_other_packages() {
        let dep_grant = Grant {
            capability: cap("net:http:https://example.com/*"),
            package: "app".to_string(),
            source: "project.config".to_string(),
        };
        let report = build_report(
            vec![PackageInput {
                name: "dep".to_string(),
                derived_source: "analyzer".to_string(),
                derived: vec![cap("net:http:https://example.com/a")],
                grants: Vec::new(),
                invalid_grants: Vec::new(),
            }],
            &[dep_grant],
        );
        let req = &report.packages[0].requirements[0];
        assert!(req.covered, "{req:?}");
    }

    #[test]
    fn permissions_json_shape() {
        let report = sample();
        let text = report.render_json().unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["summary"]["covered"], 1);
        assert_eq!(value["summary"]["missing"], 2);
        let package = &value["packages"][0];
        assert_eq!(package["name"], "app");
        assert!(package["requirements"].as_array().unwrap().len() == 3);
        assert!(package["grants"].as_array().unwrap().len() == 2);
        assert_eq!(package["invalid_grants"][0], "bogus:cap");
    }
}

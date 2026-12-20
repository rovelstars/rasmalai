use crate::LinkError;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkerKind {
    Auto,
    Wild,
    Mold,
    Lld,
    System,
}

impl LinkerKind {
    pub fn parse(value: &str) -> Option<LinkerKind> {
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(LinkerKind::Auto),
            "wild" => Some(LinkerKind::Wild),
            "mold" => Some(LinkerKind::Mold),
            "lld" => Some(LinkerKind::Lld),
            "system" => Some(LinkerKind::System),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            LinkerKind::Auto => "auto",
            LinkerKind::Wild => "wild",
            LinkerKind::Mold => "mold",
            LinkerKind::Lld => "lld",
            LinkerKind::System => "system",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkerSource {
    Flag,
    Env,
    Config,
    Auto,
}

impl LinkerSource {
    pub fn label(self) -> &'static str {
        match self {
            LinkerSource::Flag => "flag",
            LinkerSource::Env => "env RNX_LINKER",
            LinkerSource::Config => "Project.config build.linker",
            LinkerSource::Auto => "auto",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DriverChoice {
    pub driver: String,
    pub prefix_args: Vec<String>,
    pub effective: LinkerKind,
    pub requested: LinkerKind,
    pub source: LinkerSource,
    pub warnings: Vec<String>,
}

impl DriverChoice {
    pub fn describe(&self) -> String {
        let label = match self.effective {
            LinkerKind::Lld if self.prefix_args.iter().any(|a| a.starts_with("-B")) => {
                "lld (rust-lld)"
            }
            kind => kind.label(),
        };
        format!(
            "{label} via {} (requested {}, source {})",
            self.driver,
            self.requested.label(),
            self.source.label()
        )
    }

    pub fn system_fallback(&self) -> DriverChoice {
        DriverChoice {
            driver: self.driver.clone(),
            prefix_args: Vec::new(),
            effective: LinkerKind::System,
            requested: self.requested,
            source: self.source,
            warnings: Vec::new(),
        }
    }
}

static LINKER_OVERRIDE: Mutex<Option<String>> = Mutex::new(None);

pub fn set_linker_override(value: Option<String>) {
    if let Ok(mut slot) = LINKER_OVERRIDE.lock() {
        *slot = value;
    }
}

pub fn linker_override() -> Option<String> {
    LINKER_OVERRIDE.lock().ok().and_then(|slot| slot.clone())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectionReport {
    pub requested: LinkerKind,
    pub source: LinkerSource,
    pub effective: LinkerKind,
    pub driver: Option<String>,
    pub wild_present: bool,
    pub mold_present: bool,
    pub lld_present: bool,
    pub rust_lld_present: bool,
}

pub fn has_program_in(path_var: &std::ffi::OsStr, name: &str) -> bool {
    std::env::split_paths(path_var).any(|d| d.join(name).is_file())
}

pub fn has_program(name: &str) -> bool {
    std::env::var_os("PATH").map_or(false, |paths| has_program_in(&paths, name))
}

fn invalid_linker(value: &str, source: LinkerSource) -> LinkError {
    LinkError::NoLinker(format!(
        "invalid linker `{value}` from {}: expected auto, wild, mold, lld, or system",
        source.label()
    ))
}

fn requested_from(
    explicit: Option<&str>,
    env: Option<&str>,
    config: Option<&str>,
) -> Result<(LinkerKind, LinkerSource), LinkError> {
    for (value, source) in [
        (explicit, LinkerSource::Flag),
        (env, LinkerSource::Env),
        (config, LinkerSource::Config),
    ] {
        if let Some(value) = value {
            let kind = LinkerKind::parse(value).ok_or_else(|| invalid_linker(value, source))?;
            return Ok((kind, source));
        }
    }
    Ok((LinkerKind::Auto, LinkerSource::Auto))
}

fn candidate_kinds(requested: LinkerKind, target_os: &str) -> Vec<LinkerKind> {
    match requested {
        LinkerKind::Auto => {
            if target_os == "linux" {
                vec![
                    LinkerKind::Wild,
                    LinkerKind::Mold,
                    LinkerKind::Lld,
                    LinkerKind::System,
                ]
            } else {
                vec![LinkerKind::Mold, LinkerKind::Lld, LinkerKind::System]
            }
        }
        LinkerKind::Wild => vec![LinkerKind::Wild, LinkerKind::Lld, LinkerKind::System],
        LinkerKind::Mold => vec![LinkerKind::Mold, LinkerKind::Lld, LinkerKind::System],
        LinkerKind::Lld => vec![LinkerKind::Lld, LinkerKind::System],
        LinkerKind::System => vec![LinkerKind::System],
    }
}

fn wild_present(probe: &dyn Fn(&str) -> bool) -> bool {
    probe("wild") || probe("ld.wild")
}

fn lld_choice(
    probe: &dyn Fn(&str) -> bool,
    rust_lld_dir: &dyn Fn() -> Option<PathBuf>,
) -> Option<Vec<String>> {
    if probe("ld.lld") {
        return Some(vec!["-fuse-ld=lld".to_string()]);
    }
    rust_lld_dir().map(|dir| vec![format!("-B{}", dir.display()), "-fuse-ld=lld".to_string()])
}

pub fn resolve_driver(
    explicit: Option<&str>,
    env: Option<&str>,
    config: Option<&str>,
    target_os: &str,
    probe: &dyn Fn(&str) -> bool,
    rust_lld_dir: &dyn Fn() -> Option<PathBuf>,
) -> Result<DriverChoice, LinkError> {
    let (requested, source) = requested_from(explicit, env, config)?;
    let driver = ["cc", "gcc", "clang"]
        .iter()
        .find(|name| probe(name))
        .map(|name| name.to_string())
        .ok_or_else(|| {
            LinkError::NoLinker("no C driver found: install gcc or clang".to_string())
        })?;
    let mut warnings = Vec::new();
    if requested != LinkerKind::Auto && requested != LinkerKind::System {
        let missing = match requested {
            LinkerKind::Wild => target_os != "linux" || !wild_present(probe),
            LinkerKind::Mold => !probe("mold"),
            LinkerKind::Lld => lld_choice(probe, rust_lld_dir).is_none(),
            _ => false,
        };
        if missing {
            warnings.push(format!(
                "linker `{}` requested via {} is not available; falling back",
                requested.label(),
                source.label()
            ));
        }
    }
    for kind in candidate_kinds(requested, target_os) {
        let prefix_args = match kind {
            LinkerKind::Wild => {
                if target_os == "linux" && wild_present(probe) {
                    Some(vec!["-fuse-ld=wild".to_string()])
                } else {
                    None
                }
            }
            LinkerKind::Mold => {
                if probe("mold") {
                    Some(vec!["-fuse-ld=mold".to_string()])
                } else {
                    None
                }
            }
            LinkerKind::Lld => lld_choice(probe, rust_lld_dir),
            LinkerKind::System => Some(Vec::new()),
            LinkerKind::Auto => None,
        };
        if let Some(prefix_args) = prefix_args {
            return Ok(DriverChoice {
                driver,
                prefix_args,
                effective: kind,
                requested,
                source,
                warnings,
            });
        }
    }
    unreachable!("system is always a candidate")
}

pub fn describe_selection(target_os: &str) -> SelectionReport {
    let probe = |name: &str| has_program(name);
    let explicit = linker_override();
    let env = std::env::var("RNX_LINKER").ok();
    let config = config_linker_value();
    let (requested, source) =
        requested_from(explicit.as_deref(), env.as_deref(), config.as_deref())
            .unwrap_or((LinkerKind::Auto, LinkerSource::Auto));
    let rust_lld = crate::lto::find_rust_lld().ok();
    let resolved = resolve_driver(
        explicit.as_deref(),
        env.as_deref(),
        config.as_deref(),
        target_os,
        &probe,
        &|| {
            rust_lld
                .as_ref()
                .and_then(|p| p.parent().map(Path::to_path_buf))
        },
    )
    .ok();
    SelectionReport {
        requested,
        source,
        effective: resolved
            .as_ref()
            .map(|r| r.effective)
            .unwrap_or(LinkerKind::System),
        driver: resolved.map(|r| r.driver),
        wild_present: wild_present(&probe),
        mold_present: probe("mold"),
        lld_present: probe("ld.lld"),
        rust_lld_present: rust_lld.is_some(),
    }
}

pub fn config_linker_value() -> Option<String> {
    let mut dir = std::env::current_dir().ok()?;
    loop {
        let candidate = dir.join("Project.config");
        if candidate.is_file() {
            let text = std::fs::read_to_string(&candidate).ok()?;
            return extract_build_linker(&text);
        }
        if !dir.pop() {
            return None;
        }
    }
}

pub fn extract_build_linker(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let Some(start) = find_word(bytes, i, "build") else {
            return None;
        };
        let mut j = start + "build".len();
        j = skip_ws_and_quotes(bytes, j);
        if j >= bytes.len() || bytes[j] != b':' {
            i = start + "build".len();
            continue;
        }
        j = skip_ws(bytes, j + 1);
        if j >= bytes.len() || bytes[j] != b'{' {
            i = start + "build".len();
            continue;
        }
        let block = balanced_block(text, j)?;
        return extract_linker_in_block(&block);
    }
    None
}

fn extract_linker_in_block(block: &str) -> Option<String> {
    let bytes = block.as_bytes();
    let start = find_word(bytes, 0, "linker")?;
    let mut j = skip_ws(bytes, start + "linker".len());
    if j >= bytes.len() || bytes[j] != b':' {
        return None;
    }
    j = skip_ws(bytes, j + 1);
    if j >= bytes.len() || (bytes[j] != b'"' && bytes[j] != b'\'') {
        return None;
    }
    let quote = bytes[j];
    let value_start = j + 1;
    let mut end = value_start;
    while end < bytes.len() && bytes[end] != quote {
        end += 1;
    }
    if end >= bytes.len() {
        return None;
    }
    Some(block[value_start..end].to_string())
}

fn balanced_block(text: &str, open: usize) -> Option<String> {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut i = open;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(text[open + 1..i].to_string());
                }
            }
            b'"' | b'\'' => {
                let quote = bytes[i];
                i += 1;
                while i < bytes.len() && bytes[i] != quote {
                    i += 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn find_word(bytes: &[u8], from: usize, word: &str) -> Option<usize> {
    let needle = word.as_bytes();
    let mut i = from;
    while i + needle.len() <= bytes.len() {
        if &bytes[i..i + needle.len()] == needle {
            let before_ok = i == 0 || !is_ident(bytes[i - 1]);
            let after_ok = i + needle.len() >= bytes.len() || !is_ident(bytes[i + needle.len()]);
            if before_ok && after_ok {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn is_ident(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn skip_ws_and_quotes(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len()
        && (bytes[i].is_ascii_whitespace() || bytes[i] == b'"' || bytes[i] == b'\'')
    {
        i += 1;
    }
    i
}

pub fn is_linker_flag_rejection(stderr: &str) -> bool {
    let text = stderr.to_ascii_lowercase();
    [
        "-fuse-ld",
        "unrecognized command",
        "unknown option",
        "unsupported option",
        "cannot find linker",
        "unable to find linker",
        "linker input file not found",
    ]
    .iter()
    .any(|pattern| text.contains(pattern))
}

#[cfg(test)]
mod tests {
    use super::{
        DriverChoice, LinkerKind, LinkerSource, extract_build_linker, has_program_in,
        is_linker_flag_rejection, resolve_driver,
    };
    use std::ffi::OsString;
    use std::path::PathBuf;

    fn probe_present(present: &[&str]) -> impl Fn(&str) -> bool {
        let present: Vec<String> = present.iter().map(|s| s.to_string()).collect();
        move |name: &str| present.iter().any(|p| p == name)
    }

    fn resolve(
        explicit: Option<&str>,
        env: Option<&str>,
        config: Option<&str>,
        os: &str,
        present: &[&str],
    ) -> Result<DriverChoice, crate::LinkError> {
        resolve_driver(explicit, env, config, os, &probe_present(present), &|| None)
    }

    #[test]
    fn auto_prefers_wild_then_mold_then_lld_then_system_on_linux() {
        let choice = resolve_driver(
            None,
            None,
            None,
            "linux",
            &probe_present(&["cc", "wild", "mold", "ld.lld"]),
            &|| None,
        )
        .unwrap();
        assert_eq!(choice.effective, LinkerKind::Wild);
        assert_eq!(choice.prefix_args, vec!["-fuse-ld=wild".to_string()]);

        let choice = resolve(None, None, None, "linux", &["cc", "mold", "ld.lld"]).unwrap();
        assert_eq!(choice.effective, LinkerKind::Mold);

        let choice = resolve(None, None, None, "linux", &["cc", "ld.lld"]).unwrap();
        assert_eq!(choice.effective, LinkerKind::Lld);
        assert_eq!(choice.prefix_args, vec!["-fuse-ld=lld".to_string()]);

        let choice = resolve(None, None, None, "linux", &["cc"]).unwrap();
        assert_eq!(choice.effective, LinkerKind::System);
        assert!(choice.prefix_args.is_empty());
    }

    #[test]
    fn auto_on_macos_and_windows_skips_wild() {
        for os in ["macos", "windows"] {
            let choice = resolve(None, None, None, os, &["cc", "wild", "ld.lld"]).unwrap();
            assert_eq!(choice.effective, LinkerKind::Lld, "{os}");
            let choice = resolve(None, None, None, os, &["cc", "wild"]).unwrap();
            assert_eq!(choice.effective, LinkerKind::System, "{os}");
        }
    }

    #[test]
    fn env_beats_presence_config_and_auto() {
        let choice = resolve(None, Some("system"), Some("mold"), "linux", &["cc", "mold"]).unwrap();
        assert_eq!(choice.effective, LinkerKind::System);
        assert_eq!(choice.source, LinkerSource::Env);

        let choice = resolve(None, Some("mold"), Some("system"), "linux", &["cc", "mold"]).unwrap();
        assert_eq!(choice.effective, LinkerKind::Mold);
        assert_eq!(choice.source, LinkerSource::Env);
    }

    #[test]
    fn explicit_flag_beats_env() {
        let choice = resolve(
            Some("lld"),
            Some("system"),
            Some("mold"),
            "linux",
            &["cc", "ld.lld"],
        )
        .unwrap();
        assert_eq!(choice.effective, LinkerKind::Lld);
        assert_eq!(choice.source, LinkerSource::Flag);
    }

    #[test]
    fn config_used_when_no_flag_or_env() {
        let choice = resolve(None, None, Some("mold"), "linux", &["cc", "mold"]).unwrap();
        assert_eq!(choice.effective, LinkerKind::Mold);
        assert_eq!(choice.source, LinkerSource::Config);
    }

    #[test]
    fn explicit_missing_linker_warns_and_falls_back() {
        let choice = resolve(None, Some("mold"), None, "linux", &["cc", "ld.lld"]).unwrap();
        assert_eq!(choice.effective, LinkerKind::Lld);
        assert_eq!(choice.warnings.len(), 1);
        assert!(choice.warnings[0].contains("mold"));

        let choice = resolve(Some("wild"), None, None, "linux", &["cc"]).unwrap();
        assert_eq!(choice.effective, LinkerKind::System);
        assert_eq!(choice.warnings.len(), 1);
    }

    #[test]
    fn explicit_wild_on_macos_falls_back_with_warning() {
        let choice = resolve(Some("wild"), None, None, "macos", &["cc", "wild", "ld.lld"]).unwrap();
        assert_eq!(choice.effective, LinkerKind::Lld);
        assert_eq!(choice.warnings.len(), 1);
    }

    #[test]
    fn invalid_linker_name_errors_clearly() {
        let err = resolve(Some("bogus"), None, None, "linux", &["cc"]).unwrap_err();
        assert!(err.to_string().contains("invalid linker `bogus`"), "{err}");
        assert!(err.to_string().contains("flag"), "{err}");

        let err = resolve(None, Some("gold"), None, "linux", &["cc"]).unwrap_err();
        assert!(err.to_string().contains("env RNX_LINKER"), "{err}");
    }

    #[test]
    fn rust_lld_used_when_ld_lld_not_on_path() {
        let choice = resolve_driver(
            None,
            Some("lld"),
            None,
            "linux",
            &probe_present(&["cc"]),
            &|| {
                Some(PathBuf::from(
                    "/rust/lib/rustlib/x86_64-unknown-linux-gnu/bin/gcc-ld",
                ))
            },
        )
        .unwrap();
        assert_eq!(choice.effective, LinkerKind::Lld);
        assert_eq!(
            choice.prefix_args,
            vec![
                "-B/rust/lib/rustlib/x86_64-unknown-linux-gnu/bin/gcc-ld".to_string(),
                "-fuse-ld=lld".to_string()
            ]
        );
        assert!(choice.describe().contains("rust-lld"));
    }

    #[test]
    fn fake_path_scripts_drive_presence_probe() {
        let scratch = crate::scratch::dir("linker-selection");
        for name in ["cc", "mold"] {
            let script = scratch.join(name);
            std::fs::write(&script, "#!/bin/sh\nexit 0\n").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        let path_var = OsString::from(scratch.path().as_os_str());
        assert!(has_program_in(&path_var, "mold"));
        assert!(!has_program_in(&path_var, "wild"));
        assert!(!has_program_in(&path_var, "ld.lld"));
    }

    #[test]
    fn extract_build_linker_from_project_config_text() {
        let text = "export default {\n    project: { name: \"demo\" },\n    build: { linker: \"mold\" }\n}\n";
        assert_eq!(extract_build_linker(text).as_deref(), Some("mold"));

        let text = "export default { build: {\n linker: 'lld',\n} }";
        assert_eq!(extract_build_linker(text).as_deref(), Some("lld"));

        let text = "export default { project: { name: \"rebuild\" } }";
        assert_eq!(extract_build_linker(text), None);

        let text = "export default { dependencies: { linker: \"mold\" } }";
        assert_eq!(extract_build_linker(text), None);
    }

    #[test]
    fn flag_rejection_patterns_are_conservative() {
        assert!(is_linker_flag_rejection(
            "cc1: error: unrecognized command-line option '-fuse-ld=wild'"
        ));
        assert!(is_linker_flag_rejection(
            "clang: error: unknown option -fuse-ld=mold"
        ));
        assert!(!is_linker_flag_rejection("undefined reference to `main`"));
        assert!(!is_linker_flag_rejection("/usr/bin/ld: cannot find -lm"));
    }
}

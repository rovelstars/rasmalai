use crate::native::NativePrefer;
use crate::project::{BacktraceMode, PROFILE_NAMES, ProfileSettings, ProjectConfig};
use crate::rustdep::bridge::LtoMode;
use std::collections::BTreeMap;
use std::sync::OnceLock;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CliOverrides {
    pub lto_disable: Option<bool>,
    pub lto_mode: Option<LtoMode>,
    pub opt_level: Option<u8>,
    pub debug: Option<bool>,
    pub jobs: Option<usize>,
    pub memory_cap: Option<u64>,
    pub native_prefer: Option<NativePrefer>,
    pub backtrace: Option<BacktraceMode>,
    pub max_frames: Option<usize>,
    pub max_frames_full: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingSource {
    BuiltIn,
    DefaultProfile,
    ModeProfile,
    Env,
    Cli,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedConfig {
    profile: String,
    lto: LtoMode,
    opt_level: u8,
    debug: bool,
    jobs: Option<usize>,
    memory_cap: Option<u64>,
    native_prefer: NativePrefer,
    backtrace: BacktraceMode,
    max_frames: usize,
    max_frames_full: usize,
    sources: BTreeMap<&'static str, SettingSource>,
}

const SOURCE_KEYS: &[&str] = &[
    "backtrace",
    "debug",
    "jobs",
    "lto",
    "max_frames",
    "max_frames_full",
    "memory_cap",
    "native_prefer",
    "opt_level",
    "profile",
];

fn built_in_sources() -> BTreeMap<&'static str, SettingSource> {
    let mut sources = BTreeMap::new();
    for key in SOURCE_KEYS {
        sources.insert(*key, SettingSource::BuiltIn);
    }
    sources
}

fn apply_settings(config: &mut ResolvedConfig, settings: &ProfileSettings, source: SettingSource) {
    if let Some(lto) = settings.lto {
        config.lto = lto;
        config.sources.insert("lto", source);
    }
    if let Some(level) = settings.opt_level {
        config.opt_level = level;
        config.sources.insert("opt_level", source);
    }
    if let Some(debug) = settings.debug {
        config.debug = debug;
        config.sources.insert("debug", source);
    }
    if let Some(jobs) = settings.jobs {
        config.jobs = Some(jobs);
        config.sources.insert("jobs", source);
    }
    if let Some(cap) = settings.memory_cap {
        config.memory_cap = Some(cap);
        config.sources.insert("memory_cap", source);
    }
    if let Some(prefer) = settings.native_prefer {
        config.native_prefer = prefer;
        config.sources.insert("native_prefer", source);
    }
    if let Some(diag) = &settings.diagnostics {
        if let Some(backtrace) = diag.backtrace {
            config.backtrace = backtrace;
            config.sources.insert("backtrace", source);
        }
        if let Some(value) = diag.max_frames {
            config.max_frames = value;
            config.sources.insert("max_frames", source);
        }
        if let Some(value) = diag.max_frames_full {
            config.max_frames_full = value;
            config.sources.insert("max_frames_full", source);
        }
    }
}

fn apply_overrides(config: &mut ResolvedConfig, overrides: &CliOverrides) {
    if let Some(lto) = overrides.lto_mode {
        config.lto = lto;
        config.sources.insert("lto", SettingSource::Cli);
    }
    if overrides.lto_disable == Some(true) {
        config.lto = LtoMode::Off;
        config.sources.insert("lto", SettingSource::Cli);
    }
    if let Some(level) = overrides.opt_level {
        config.opt_level = level;
        config.sources.insert("opt_level", SettingSource::Cli);
    }
    if let Some(debug) = overrides.debug {
        config.debug = debug;
        config.sources.insert("debug", SettingSource::Cli);
    }
    if let Some(jobs) = overrides.jobs {
        config.jobs = Some(jobs);
        config.sources.insert("jobs", SettingSource::Cli);
    }
    if let Some(cap) = overrides.memory_cap {
        config.memory_cap = Some(cap);
        config.sources.insert("memory_cap", SettingSource::Cli);
    }
    if let Some(prefer) = overrides.native_prefer {
        config.native_prefer = prefer;
        config.sources.insert("native_prefer", SettingSource::Cli);
    }
    if let Some(backtrace) = overrides.backtrace {
        config.backtrace = backtrace;
        config.sources.insert("backtrace", SettingSource::Cli);
    }
    if let Some(value) = overrides.max_frames {
        config.max_frames = value;
        config.sources.insert("max_frames", SettingSource::Cli);
    }
    if let Some(value) = overrides.max_frames_full {
        config.max_frames_full = value;
        config.sources.insert("max_frames_full", SettingSource::Cli);
    }
}

pub fn resolve_defaults(profile: &str, overrides: &CliOverrides) -> ResolvedConfig {
    let mut config = ResolvedConfig {
        profile: profile.to_string(),
        lto: LtoMode::Thin,
        opt_level: 1,
        debug: false,
        jobs: None,
        memory_cap: None,
        native_prefer: NativePrefer::None,
        backtrace: BacktraceMode::Auto,
        max_frames: 8,
        max_frames_full: 64,
        sources: built_in_sources(),
    };
    apply_overrides(&mut config, overrides);
    config
}

impl Default for ResolvedConfig {
    fn default() -> Self {
        resolve_defaults("release", &CliOverrides::default())
    }
}

impl ResolvedConfig {
    pub fn profile(&self) -> &str {
        &self.profile
    }

    pub fn lto(&self) -> LtoMode {
        self.lto
    }

    pub fn bridge_lto(&self) -> LtoMode {
        self.lto
    }

    pub fn opt_level(&self) -> u8 {
        self.opt_level
    }

    pub fn debug(&self) -> bool {
        self.debug
    }

    pub fn jobs(&self) -> Option<usize> {
        self.jobs
    }

    pub fn memory_cap(&self) -> Option<u64> {
        self.memory_cap
    }

    pub fn native_prefer(&self) -> NativePrefer {
        self.native_prefer
    }

    pub fn backtrace(&self) -> BacktraceMode {
        self.backtrace
    }

    pub fn max_frames(&self) -> usize {
        self.max_frames
    }

    pub fn max_frames_full(&self) -> usize {
        self.max_frames_full
    }

    pub fn source(&self, key: &str) -> SettingSource {
        self.sources.get(key).copied().unwrap_or(SettingSource::BuiltIn)
    }

    pub fn fingerprint(&self) -> String {
        let mut out = String::new();
        for key in self.sources.keys() {
            let value = match *key {
                "profile" => self.profile.clone(),
                "lto" => format!("{:?}", self.lto),
                "opt_level" => self.opt_level.to_string(),
                "debug" => self.debug.to_string(),
                "jobs" => match self.jobs {
                    Some(value) => value.to_string(),
                    None => "none".to_string(),
                },
                "memory_cap" => match self.memory_cap {
                    Some(value) => value.to_string(),
                    None => "none".to_string(),
                },
                "native_prefer" => format!("{:?}", self.native_prefer),
                "backtrace" => self.backtrace.as_str().to_string(),
                "max_frames" => self.max_frames.to_string(),
                "max_frames_full" => self.max_frames_full.to_string(),
                _ => String::new(),
            };
            out.push_str(key);
            out.push('=');
            out.push_str(&value);
            out.push('\n');
        }
        out
    }
}

impl ProjectConfig {
    pub fn resolve(&self, profile: &str, overrides: &CliOverrides) -> Result<ResolvedConfig, String> {
        if !PROFILE_NAMES.contains(&profile) {
            return Err(format!(
                "unknown profile '{profile}' in 'profiles'; expected one of {}",
                PROFILE_NAMES.join(", ")
            ));
        }
        let mut config = resolve_defaults(profile, &CliOverrides::default());
        apply_settings(&mut config, &self.profiles.default, SettingSource::DefaultProfile);
        if profile != "default" {
            if let Some(settings) = self.profiles.modes.get(profile) {
                apply_settings(&mut config, settings, SettingSource::ModeProfile);
            }
        }
        apply_overrides(&mut config, overrides);
        Ok(config)
    }
}

static CURRENT: OnceLock<ResolvedConfig> = OnceLock::new();

pub fn install(config: ResolvedConfig) {
    let _ = CURRENT.set(config);
}

pub fn current() -> &'static ResolvedConfig {
    CURRENT.get_or_init(ResolvedConfig::default)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{DiagnosticsSettings, Profiles};

    fn config(default: ProfileSettings, modes: &[(&str, ProfileSettings)]) -> ProjectConfig {
        let mut profiles = Profiles { default, modes: BTreeMap::new() };
        for (name, settings) in modes {
            profiles.modes.insert((*name).to_string(), settings.clone());
        }
        ProjectConfig {
            name: "demo".to_string(),
            version: "0.1.0".to_string(),
            description: String::new(),
            engine: String::new(),
            targets: Vec::new(),
            capabilities: Vec::new(),
            entries: Default::default(),
            registry: None,
            registries: BTreeMap::new(),
            dependencies: BTreeMap::new(),
            permissions: None,
            keywords: Vec::new(),
            artifacts: None,
            rust_bridge_artifacts: None,
            shims: None,
            license: None,
            native_pins: BTreeMap::new(),
            patch: None,
            tasks: BTreeMap::new(),
            bindgen: None,
            profiles,
        }
    }

    #[test]
    fn defaults_match_current_behavior() {
        let config = resolve_defaults("release", &CliOverrides::default());
        assert_eq!(config.profile(), "release");
        assert_eq!(config.lto(), LtoMode::Thin);
        assert_eq!(config.bridge_lto(), LtoMode::Thin);
        assert_eq!(config.opt_level(), 1);
        assert!(!config.debug());
        assert_eq!(config.jobs(), None);
        assert_eq!(config.memory_cap(), None);
        assert_eq!(config.native_prefer(), NativePrefer::None);
        assert_eq!(config.backtrace(), BacktraceMode::Auto);
        assert_eq!(config.max_frames(), 8);
        assert_eq!(config.max_frames_full(), 64);
        assert_eq!(config.source("lto"), SettingSource::BuiltIn);
    }

    #[test]
    fn merges_default_and_named_profiles() {
        let default = ProfileSettings { lto: Some(LtoMode::Fat), jobs: Some(4), ..Default::default() };
        let project = config(
            default,
            &[
                ("release", ProfileSettings { lto: Some(LtoMode::Thin), ..Default::default() }),
                ("dev", ProfileSettings { lto: Some(LtoMode::Off), debug: Some(true), ..Default::default() }),
                ("bench", ProfileSettings { opt_level: Some(0), ..Default::default() }),
            ],
        );
        let release = project.resolve("release", &CliOverrides::default()).unwrap();
        assert_eq!(release.lto(), LtoMode::Thin);
        assert_eq!(release.jobs(), Some(4));
        assert_eq!(release.source("lto"), SettingSource::ModeProfile);
        assert_eq!(release.source("jobs"), SettingSource::DefaultProfile);
        let dev = project.resolve("dev", &CliOverrides::default()).unwrap();
        assert_eq!(dev.lto(), LtoMode::Off);
        assert!(dev.debug());
        let bench = project.resolve("bench", &CliOverrides::default()).unwrap();
        assert_eq!(bench.lto(), LtoMode::Fat);
        assert_eq!(bench.opt_level(), 0);
        let check = project.resolve("check", &CliOverrides::default()).unwrap();
        assert_eq!(check.lto(), LtoMode::Fat);
    }

    #[test]
    fn overrides_beat_profiles() {
        let project = config(
            ProfileSettings { lto: Some(LtoMode::Fat), opt_level: Some(1), ..Default::default() },
            &[("release", ProfileSettings { lto: Some(LtoMode::Thin), ..Default::default() })],
        );
        let overrides = CliOverrides {
            opt_level: Some(0),
            lto_mode: Some(LtoMode::Thin),
            lto_disable: Some(true),
            max_frames: Some(2),
            ..Default::default()
        };
        let resolved = project.resolve("release", &overrides).unwrap();
        assert_eq!(resolved.opt_level(), 0);
        assert_eq!(resolved.lto(), LtoMode::Off);
        assert_eq!(resolved.max_frames(), 2);
        assert_eq!(resolved.source("lto"), SettingSource::Cli);
        assert_eq!(resolved.source("opt_level"), SettingSource::Cli);
    }

    #[test]
    fn diagnostics_resolve_from_profile_layers() {
        let project = config(
            ProfileSettings {
                diagnostics: Some(DiagnosticsSettings {
                    backtrace: Some(BacktraceMode::On),
                    max_frames: Some(12),
                    ..Default::default()
                }),
                ..Default::default()
            },
            &[(
                "dev",
                ProfileSettings {
                    diagnostics: Some(DiagnosticsSettings {
                        backtrace: Some(BacktraceMode::Full),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            )],
        );
        let dev = project.resolve("dev", &CliOverrides::default()).unwrap();
        assert_eq!(dev.backtrace(), BacktraceMode::Full);
        assert_eq!(dev.max_frames(), 12);
        assert_eq!(dev.max_frames_full(), 64);
        assert_eq!(dev.source("backtrace"), SettingSource::ModeProfile);
        assert_eq!(dev.source("max_frames"), SettingSource::DefaultProfile);
    }

    #[test]
    fn resolver_ignores_environment() {
        unsafe {
            std::env::set_var("RNX_RUST_LTO_MODE", "fat");
            std::env::set_var("RNX_BACKTRACE", "full");
        }
        let project = config(ProfileSettings::default(), &[]);
        let resolved = project.resolve("release", &CliOverrides::default()).unwrap();
        assert_eq!(resolved.lto(), LtoMode::Thin);
        assert_eq!(resolved.backtrace(), BacktraceMode::Auto);
        unsafe {
            std::env::remove_var("RNX_RUST_LTO_MODE");
            std::env::remove_var("RNX_BACKTRACE");
        }
    }

    #[test]
    fn fingerprint_is_stable_and_ordered() {
        let project = config(
            ProfileSettings { lto: Some(LtoMode::Fat), ..Default::default() },
            &[("release", ProfileSettings { jobs: Some(3), ..Default::default() })],
        );
        let first = project.resolve("release", &CliOverrides::default()).unwrap();
        let second = project.resolve("release", &CliOverrides::default()).unwrap();
        assert_eq!(first.fingerprint(), second.fingerprint());
        let fingerprint = first.fingerprint();
        let keys: Vec<&str> = fingerprint.lines().map(|line| line.split('=').next().unwrap_or("")).collect();
        let mut sorted = keys.clone();
        sorted.sort();
        assert_eq!(keys, sorted);
        assert!(fingerprint.contains("lto=Fat"), "{fingerprint}");
        assert!(fingerprint.contains("jobs=3"), "{fingerprint}");
    }

    #[test]
    fn unknown_profile_is_rejected() {
        let project = config(ProfileSettings::default(), &[]);
        let err = project.resolve("prod", &CliOverrides::default()).unwrap_err();
        assert!(err.contains("unknown profile 'prod'"), "{err}");
        assert!(err.contains("default, dev, debug, release, bench, test, run, check, repl"), "{err}");
    }

}

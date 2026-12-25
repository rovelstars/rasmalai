use clap::{Parser, Subcommand};
use clap_complete::Shell;
use std::path::PathBuf;

#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorWhen {
    Auto,
    Always,
    Never,
}

#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum SbomFormat {
    Cyclonedx,
    Spdx,
}

#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum CpuVersionsArg {
    Fat,
    Baseline,
}

pub fn resolve_cpu_versions(v: Option<CpuVersionsArg>) -> llvm::codegen::CpuVersions {
    match v {
        Some(CpuVersionsArg::Fat) => llvm::codegen::CpuVersions::Fat,
        Some(CpuVersionsArg::Baseline) => llvm::codegen::CpuVersions::Baseline,
        None => llvm::codegen::CpuVersions::from_env(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Dev,
    Debug,
    Release,
    Bench,
    Test,
    Run,
    Check,
    Repl,
}

impl Mode {
    pub fn from_command(command: &Command) -> Self {
        match command {
            Command::Dev { .. } => Mode::Dev,
            // `--release` is deprecated and ignored: optimized is already the default.
            Command::Build { debug: true, .. } => Mode::Debug,
            Command::Build { .. } => Mode::Release,
            Command::Bench { .. } => Mode::Bench,
            Command::Test { .. } => Mode::Test,
            Command::Run { .. } => Mode::Run,
            Command::Check { .. } => Mode::Check,
            Command::Repl => Mode::Repl,
            // These commands are not build profiles, so they share the neutral run profile.
            Command::Explain { .. }
            | Command::CpuFeatures
            | Command::Init { .. }
            | Command::Setup { .. }
            | Command::Lsp
            | Command::Lint { .. }
            | Command::Fmt { .. }
            | Command::Lock { .. }
            | Command::Update { .. }
            | Command::Fetch { .. }
            | Command::Install { .. }
            | Command::X { .. }
            | Command::Download { .. }
            | Command::Doctor { .. }
            | Command::Watch { .. }
            | Command::Timings { .. }
            | Command::Outdated { .. }
            | Command::Doc { .. }
            | Command::Pack { .. }
            | Command::Unpack { .. }
            | Command::Publish { .. }
            | Command::Unpublish { .. }
            | Command::Vendor { .. }
            | Command::Audit { .. }
            | Command::Add { .. }
            | Command::Target { .. }
            | Command::Sysroot { .. }
            | Command::Cache { .. }
            | Command::Clean { .. }
            | Command::Bindgen { .. }
            | Command::Bridge { .. }
            | Command::Task { .. }
            | Command::Permissions { .. }
            | Command::Completions { .. }
            | Command::Node { .. }
            | Command::Lower { .. }
            | Command::Mcp => Mode::Run,
        }
    }

    pub fn profile(self) -> &'static str {
        match self {
            Mode::Dev => "dev",
            Mode::Debug => "debug",
            Mode::Release => "release",
            Mode::Bench => "bench",
            Mode::Test => "test",
            Mode::Run => "run",
            Mode::Check => "check",
            Mode::Repl => "repl",
        }
    }
}

#[derive(Parser, Debug)]
#[command(
    name = "rnx",
    author,
    version,
    about = "Rasmalai systems language compiler and developer toolchain",
    long_about = "Rasmalai systems language compiler and developer toolchain.\n\n`rnx --version` prints the full build record: version, commit hash, build timestamp, install kind, executable path, standard library source, target triple, and backend versions.",
    after_help = "Examples:\n  rnx init hello && cd hello && rnx run\n  rnx test --filter parser\n  rnx bench --filter map\n  rnx doc --open",
    styles = crate::styles::aura_clap_styles()
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,

    /// Strip all ANSI color escapes from terminal output (same as `--color=never`)
    #[arg(long, global = true)]
    pub no_color: bool,

    /// When to use color: `auto`, `always` (keep escapes in a pipe), or `never`
    #[arg(long, global = true, value_name = "WHEN", default_value = "auto")]
    pub color: ColorWhen,

    /// Enable verbose diagnostic and pipeline logging
    #[arg(short, long, global = true)]
    pub verbose: bool,

    /// Suppress progress banners and non-error telemetry
    #[arg(short, long, global = true)]
    pub quiet: bool,

    /// Backtrace rendering: off, auto, on, or full. Overrides Project.config and RNX_BACKTRACE.
    #[arg(long, global = true, value_name = "MODE")]
    pub backtrace: Option<String>,

    /// Resolve every native dependency from the host system (`pkg-config` verified, fail-closed)
    #[arg(long, global = true, conflicts_with = "prefer_bundled")]
    pub prefer_system: bool,

    /// Resolve every native dependency from bundled OCI blobs (role-plus-platform match)
    #[arg(long, global = true, conflicts_with = "prefer_system")]
    pub prefer_bundled: bool,

    /// Use a custom sysroot directory instead of probing the host
    /// (`lib/rustlib/<triple>/lib` for link inputs). Reads RNX_SYSROOT when
    /// the flag is absent.
    #[arg(long, global = true, env = "RNX_SYSROOT")]
    pub sysroot: Option<PathBuf>,

    /// Print a toolchain value and exit (`sysroot` prints the effective root)
    #[arg(long, global = true)]
    pub print: Option<String>,

    /// Disable network access for this command (target packs and registry seeding use local caches only)
    #[arg(long, global = true)]
    pub offline: bool,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Start an interactive JIT shell
    Repl,
    /// Lower a source file to versioned LIR text
    Lower {
        /// Input .rnx source file
        input: PathBuf,
        /// Output .lir file path
        #[arg(short = 'o', long = "out", value_name = "OUT")]
        out: PathBuf,
        /// Target triple override (e.g. x86_64-unknown-linux-gnu)
        #[arg(long)]
        target: Option<String>,
        /// Optimization level (0, 1, 2, or 3)
        #[arg(short = 'O', long = "opt-level", default_value = "1")]
        opt_level: String,
        /// Entry function name
        #[arg(long, default_value = "Main")]
        entry: String,
    },
    /// Run with hot reload: watch sources, swap function bodies without restart
    Dev {
        /// Target entry file (defaults to current directory)
        path: Option<PathBuf>,
        /// Entry function name
        #[arg(long, default_value = "Main")]
        entry: String,
        /// Never re-invoke the entry after a swap (for background services)
        #[arg(long = "no-rerun")]
        no_rerun: bool,
        /// Serve MCP over stdio alongside the watcher (eval_code, hot_reload, get_diagnostics)
        #[arg(long)]
        mcp: bool,
        /// Write a PNG of the window after the first frame and after each hot update
        #[arg(long = "screenshot", value_name = "PATH")]
        screenshot: Option<PathBuf>,
    },
    /// Compile package or file into a native binary
    Build {
        /// Target entry path or directory (defaults to current directory)
        path: Option<PathBuf>,
        /// Entry function name
        #[arg(long, default_value = "Main")]
        entry: String,
        /// Deprecated: builds are optimized by default
        #[arg(long, hide = true)]
        release: bool,
        /// Build a static library instead of an executable
        #[arg(long)]
        lib: bool,
        /// Prefix every C export symbol with `<prefix>_` (only with --lib)
        #[arg(long = "lib-prefix")]
        lib_prefix: Option<String>,
        /// Emit an unlinked object file and skip linking
        #[arg(long)]
        emit_obj: bool,
        /// Link the trampoline wrappers ahead of the runtime archive: the direct, stageb, and lowering wrappers. Opt-in, ELF Linux glibc x86_64/aarch64 only (or RNX_TRAMPOLINE_ARCHIVE=1). Most wrappers return raw C buffers or a raw fd instead of the Rust array, string, error-string, or reactor-handle conventions; see the trampoline sources for the raw-convention caveats. A writable map of a protected path still traps with S301. kill, longjmp, _longjmp, and rnx_process_kill stay excluded
        #[arg(long = "trampoline-archive", env = "RNX_TRAMPOLINE_ARCHIVE")]
        trampoline_archive: bool,
        /// Target triple override (e.g. x86_64-unknown-linux-gnu)
        #[arg(long)]
        target: Option<String>,
        /// CPU feature-set clones for native builds: `fat` (default) builds every feature bundle with runtime dispatch; `baseline` builds the baseline only. Ignored by JIT/interpreter execution. Reads RNX_CPU_VERSIONS when the flag is absent; the flag wins
        #[arg(long = "cpu-versions", value_name = "MODE", env = "RNX_CPU_VERSIONS")]
        cpu_versions: Option<CpuVersionsArg>,
        /// Verify Project.deplock checksums (floating ranges always resolve from the lock; accepted for compatibility)
        #[arg(long)]
        locked: bool,
        /// Optimization level (0 or 1)
        #[arg(short = 'O', long = "opt-level", default_value = "1", hide = true)]
        opt_level: String,
        /// Print per-pass compile timings to stderr
        #[arg(long, hide = true)]
        time_passes: bool,
        /// Dump macro expansions before/after to `.rnx-cache/expansions/`
        #[arg(long, hide = true)]
        expand_macros: bool,
        /// Write a Chrome trace event file
        #[arg(long, hide = true)]
        trace: Option<PathBuf>,
        /// Build an unoptimized artifact with native debug info
        #[arg(long = "debug")]
        debug: bool,
        /// Package selection for workspace builds
        #[arg(short = 'p', long = "package")]
        package: Option<String>,
        /// Read the manifest, lock, and capability ceiling from this project
        #[arg(long, value_name = "DIR")]
        context: Option<PathBuf>,
        /// Parallel worker count (or RNX_JOBS). Default: available parallelism
        #[arg(long, env = "RNX_JOBS")]
        jobs: Option<usize>,
        /// Build memory cap in bytes; KB/MB/GB suffixes allowed (or RNX_MEMORY_CAP). Default: min(50% RAM, 8GB); 4GB when RAM size is unreadable
        #[arg(long, env = "RNX_MEMORY_CAP", value_parser = crate::parse_memory_cap)]
        memory_cap: Option<u64>,
        /// Promote performance warnings to hard errors: bare flag denies all (P201-P203); or comma list, repeatable, e.g. --deny-perf-lints=P201,P203 (or RNX_DENY_PERF_LINTS when the flag is absent; the flag overrides the env)
        #[arg(long = "deny-perf-lints", num_args = 0..=1, default_missing_value = "ALL", require_equals = true, value_delimiter = ',')]
        deny_perf_lints: Vec<String>,
        /// Run the performance scan and show Tier-1 performance notes (P101/P102); the scan and its P202/P203 warnings are off by default (or RNX_SHOW_PERF_NOTES=1 when the flag is absent; the flag overrides the env)
        #[arg(long = "show-perf-notes", alias = "perf-notes")]
        show_perf_notes: bool,
        /// Apply the P201 ZeroInit autofix: preview a unified diff, rewrite sources in place with .bak backups, then verify (re-parse, rebuild, receipt, checksum)
        #[arg(long = "fix")]
        fix: bool,
        /// Overwrite existing .bak backups when fixing
        #[arg(long = "fix-force")]
        fix_force: bool,
        /// Keep .bak backups after a successful fix
        #[arg(long = "fix-keep-backup")]
        fix_keep_backup: bool,
        /// Build the generated benchmark harness instead of the package entry
        #[arg(long = "bench-harness", value_name = "FILTER", num_args = 0..=1, default_missing_value = "", hide = true)]
        bench_harness: Option<String>,
        /// Distribute missing @std product builds to mesh nodes (or RNX_MESH=1); falls back to a local build on any mesh failure
        #[arg(long)]
        mesh: bool,
        /// Directed mesh discovery target `ip:port`, repeatable; the shared token comes from RNX_MESH_TOKEN only
        #[arg(long = "mesh-peer", value_name = "ADDR")]
        mesh_peers: Vec<String>,
    },
    /// Fast type-check and semantic validation
    Check {
        /// Files or directories to check
        paths: Vec<PathBuf>,
        /// Package selection for workspace checks
        #[arg(short = 'p', long = "package")]
        package: Option<String>,
        /// Emit machine-readable JSON diagnostics
        #[arg(long)]
        json: bool,
        /// Dump macro expansions before/after to `.rnx-cache/expansions/`
        #[arg(long)]
        expand_macros: bool,
    },
    /// Compile and execute the immediate entry module
    Run {
        /// Target entry path or directory (defaults to current directory)
        path: Option<PathBuf>,
        /// Entry function name
        #[arg(long, default_value = "Main")]
        entry: String,
        /// Package selection
        #[arg(short = 'p', long = "package")]
        package: Option<String>,
        /// Read the manifest, lock, and capability ceiling from this project
        #[arg(long, value_name = "DIR")]
        context: Option<PathBuf>,
        /// Verify Project.deplock checksums (floating ranges always resolve from the lock; accepted for compatibility)
        #[arg(long)]
        locked: bool,
        /// Optimization level (0 or 1)
        #[arg(short = 'O', long = "opt-level", default_value = "1", hide = true)]
        opt_level: String,
        /// Differential oracle; not part of the authored workflow
        #[arg(long, default_value = "cranelift", hide = true)]
        backend: String,
        /// Print per-pass compile timings to stderr
        #[arg(long, hide = true)]
        time_passes: bool,
        /// Dump macro expansions before/after to `.rnx-cache/expansions/`
        #[arg(long, hide = true)]
        expand_macros: bool,
        /// Write a Chrome trace event file
        #[arg(long, hide = true)]
        trace: Option<PathBuf>,
        /// Append JIT symbol entries for perf tooling
        #[arg(long, hide = true)]
        perf_map: bool,
        /// CPU feature-set mode (accepted for symmetry with `build`; JIT/interpreter runs execute host-native code, so it has no effect there). Reads RNX_CPU_VERSIONS when the flag is absent; the flag wins
        #[arg(long = "cpu-versions", value_name = "MODE", env = "RNX_CPU_VERSIONS")]
        cpu_versions: Option<CpuVersionsArg>,
        /// Parallel worker count (or RNX_JOBS). Default: available parallelism
        #[arg(long, env = "RNX_JOBS")]
        jobs: Option<usize>,
        /// Build memory cap in bytes; KB/MB/GB suffixes allowed (or RNX_MEMORY_CAP). Default: min(50% RAM, 8GB); 4GB when RAM size is unreadable
        #[arg(long, env = "RNX_MEMORY_CAP", value_parser = crate::parse_memory_cap)]
        memory_cap: Option<u64>,
        /// Arguments passed directly to the compiled executable
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Print the meaning and fix hint for a diagnostic code
    Explain {
        /// Diagnostic code to explain
        code: Option<String>,
    },
    /// Print the CPU feature mask (hex) this machine reports
    CpuFeatures,
    /// Scaffold a new Rasmalai project
    Init {
        /// Project name
        name: Option<String>,
    },
    /// Configure editor integration (LSP and highlighting)
    Setup {
        /// Editor to configure: vscode, zed, helix, neovim
        editor: Option<String>,
    },
    /// Spawn the language server over standard I/O
    Lsp,
    /// Analyze source code for diagnostics and anti-patterns
    Lint {
        /// Files or directories to lint
        paths: Vec<PathBuf>,
        /// Package selection
        #[arg(short = 'p', long = "package")]
        package: Option<String>,
        /// Emit SARIF report
        #[arg(long)]
        sarif: bool,
        /// Emit machine-readable JSON diagnostics
        #[arg(long)]
        json: bool,
        /// Fail when any warning is present
        #[arg(long)]
        deny_warnings: bool,
        /// Apply safe mechanical fixes (underscore renames)
        #[arg(long)]
        fix: bool,
    },
    /// Format source files according to the style specification
    Fmt {
        /// Files or directories to format (defaults to current directory)
        paths: Vec<PathBuf>,
        /// Report unformatted files without writing
        #[arg(long)]
        check: bool,
        /// Print unified diffs without writing
        #[arg(long)]
        diff: bool,
    },
    /// Resolve dependencies and write Project.deplock
    Lock {
        /// Package selection
        #[arg(short = 'p', long = "package")]
        package: Option<String>,
        /// Record the installed target pack for this triple in `sysroots`
        #[arg(long)]
        target: Option<String>,
        /// Record a published bridge index digest (`sha256:<64 hex>`) as `rust.artifactDigest` in Project.deplock instead of resolving
        #[arg(long = "pin-bridge", value_name = "DIGEST")]
        pin_bridge: Option<String>,
    },
    /// Re-resolve registry ranges and rewrite Project.deplock with new digests
    Update {
        /// Only update these dependencies (`name` or `name@range`; `latest` resolves then pins)
        packages: Vec<String>,
        /// Allow crossing major versions (explicit `name@range` selectors always may)
        #[arg(long)]
        major: bool,
        /// Package selection for workspace builds
        #[arg(short = 'p', long = "package")]
        package: Option<String>,
    },
    /// Fetch dependencies into the cache and precompile dep products
    Fetch {
        /// Package selection
        #[arg(short = 'p', long = "package")]
        package: Option<String>,
    },
    /// Resolve, download, and precompile every dependency (lock + fetch)
    Install {
        /// Package selection
        #[arg(short = 'p', long = "package")]
        package: Option<String>,
    },
    /// Download and run a CLI tool from a package (npx-style)
    X {
        /// Package name, optionally versioned (`@scope/tool@1.2.3`)
        package: String,
        /// Bin name from entries.bins (optional when the package declares exactly one)
        bin: Option<String>,
        /// Approve the package's declared capabilities without prompting
        #[arg(long)]
        yes: bool,
        /// Arguments passed to the tool
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Download libraries from the registry into the cache
    Download {
        /// Packages to download (`name` or `name@range`; seeds every `@std/*` when empty)
        packages: Vec<String>,
        /// Seed the project-local cache instead of the global cache
        #[arg(long)]
        local: bool,
        /// Registry endpoint URL (or RNX_REGISTRY)
        #[arg(long, env = "RNX_REGISTRY")]
        registry: Option<String>,
    },
    /// Watch paths and rerun shell commands on change (default command: `rnx build`)
    Watch {
        /// Shell command to run on startup and after each change; repeatable, runs in order and stops at the first failure
        #[arg(short = 'x', value_name = "CMD")]
        execute: Vec<String>,
        /// Path to watch recursively; repeatable (defaults to the project root, or the current directory)
        #[arg(short = 'w', value_name = "PATH")]
        watch_paths: Vec<PathBuf>,
        /// Quiet period in milliseconds after the last event before rerunning (default: the watcher's 15 ms debounce)
        #[arg(long = "debounce-ms", value_name = "N")]
        debounce_ms: Option<u64>,
        /// Clear the terminal before each run
        #[arg(long)]
        clear: bool,
        /// Run the command chain once and exit with its status (CI-friendly)
        #[arg(long)]
        once: bool,
    },
    /// Build the current project and report per-pass timings plus per-dependency cache hits
    Timings {
        /// Target entry path or directory (defaults to current directory)
        path: Option<PathBuf>,
        /// Emit schema-1 JSON: {schema, total_ms, phases[{name, ms}], deps[{name, hit, ms}], trace}
        #[arg(long)]
        json: bool,
        /// Package selection for workspace builds
        #[arg(short = 'p', long = "package")]
        package: Option<String>,
        /// Write the Chrome trace JSON to this path instead of `.rnx-cache/timings.trace.json`
        #[arg(long = "trace-out", value_name = "PATH")]
        trace_out: Option<PathBuf>,
    },
    /// Report locked registry versions that have a newer compatible release (report only; never rewrites Project.deplock)
    Outdated {
        /// Package selection for workspace builds
        #[arg(short = 'p', long = "package")]
        package: Option<String>,
        /// Emit schema-1 JSON: {schema, outdated[{name, locked, available, major}]}
        #[arg(long)]
        json: bool,
    },
    /// Check toolchain health and optionally repair the stdlib cache
    Doctor {
        /// Re-download missing standard library packages into the global cache
        #[arg(long = "repair-std")]
        repair_std: bool,
        /// Registry endpoint URL (or RNX_REGISTRY)
        #[arg(long, env = "RNX_REGISTRY")]
        registry: Option<String>,
    },
    /// Generate static documentation site
    Doc {
        /// Package selection
        #[arg(short = 'p', long = "package")]
        package: Option<String>,
        /// Open the rendered site in a browser
        #[arg(long)]
        open: bool,
        /// Skip path-dependency packages
        #[arg(long)]
        no_deps: bool,
        /// Include default and private items, not just `pub`
        #[arg(long, visible_alias = "private")]
        all: bool,
        /// Emit machine-readable JSON instead of the HTML site
        #[arg(long)]
        json: bool,
        /// Serve the generated site over HTTP on 127.0.0.1 (ephemeral port) until killed
        #[arg(long, conflicts_with = "json")]
        serve: bool,
        /// Write output under this directory instead of `target/doc`
        #[arg(long)]
        out_dir: Option<PathBuf>,
        /// Document the standard library (from the seeded global cache) instead of a project
        #[arg(long)]
        stdlib: bool,
    },
    /// Pack the project into a distributable archive
    Pack {
        /// Package selection
        #[arg(short = 'p', long = "package")]
        package: Option<String>,
        /// Output directory for archives
        #[arg(long)]
        out_dir: Option<PathBuf>,
        /// Compress archives with gzip
        #[arg(long, short = 'z')]
        gzip: bool,
    },
    /// Unpack a distributable archive
    Unpack {
        /// Archive file to unpack
        archive: Option<String>,
        /// Destination directory
        #[arg(long)]
        out_dir: Option<String>,
    },
    /// Publish the current project to the Rasmalai registry
    Publish {
        /// Registry base URL
        #[arg(long, default_value = "https://rasmalai.rovelstars.com")]
        registry: String,
        /// Publisher authentication token (or RNX_TOKEN)
        #[arg(long, env = "RNX_TOKEN")]
        token: Option<String>,
        /// Author-asserted OCI index digest for the `artifacts` image (one digest for the one image)
        #[arg(long)]
        artifact: Option<String>,
        #[command(subcommand)]
        action: Option<PublishAction>,
    },
    /// Remove a version published in the last 72 hours (`name@version`)
    Unpublish {
        /// Version coordinate to remove
        target: String,
        /// Registry base URL
        #[arg(long, default_value = "https://rasmalai.rovelstars.com")]
        registry: String,
        /// Publisher authentication token (or RNX_TOKEN)
        #[arg(long, env = "RNX_TOKEN")]
        token: Option<String>,
    },
    /// Copy local package sources into .vendor/ (downloads from the registry first when missing)
    Vendor {
        /// Packages to vendor (defaults to the scope's git dependencies)
        packages: Vec<String>,
        /// Destination directory (defaults to .vendor/ under the scope root)
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// Audit a package directory for security capabilities
    Audit {
        /// Package directory to audit (defaults to current directory)
        #[arg(long)]
        path: Option<PathBuf>,
        /// Emit the full capability report as JSON
        #[arg(long)]
        json: bool,
        /// Emit the minimal publishing manifest as JSON
        #[arg(long)]
        export_manifest: bool,
        /// Report the resolved license graph (per-package SPDX, linkage, obligations, conflicts)
        #[arg(long)]
        licenses: bool,
        /// Fail when a locked dependency carries one of these SPDX ids (comma-separated, repeatable)
        #[arg(long = "deny-license", value_delimiter = ',')]
        deny_license: Vec<String>,
        /// Registry base URL for the advisory feed (or RNX_REGISTRY)
        #[arg(long, env = "RNX_REGISTRY")]
        registry: Option<String>,
        /// Emit a software bill of materials for the locked dependencies instead of the audit report (`cyclonedx` or `spdx`)
        #[arg(long = "sbom", value_name = "FORMAT")]
        sbom: Option<SbomFormat>,
        /// Write the SBOM to this file instead of stdout (requires --sbom)
        #[arg(long = "sbom-out", value_name = "PATH", requires = "sbom")]
        sbom_out: Option<PathBuf>,
    },
    /// Add a package dependency with capability approval (`name[@range]` from the registry or `--path <dir>` local)
    Add {
        /// Dependency name (must match its `Project.config` name; append `@range` for registry versions)
        package: String,
        /// Local directory containing the package (omit to resolve `package` from the registry)
        #[arg(long)]
        path: Option<PathBuf>,
        /// Approve exactly these comma-separated capabilities non-interactively
        #[arg(long)]
        accept_caps: Option<String>,
        /// Approve all deduced capabilities non-interactively
        #[arg(long)]
        accept_all_caps: bool,
    },
    /// Time bench blocks in an optimized native build
    Bench {
        /// Package selection
        #[arg(short = 'p', long = "package")]
        package: Option<String>,
        /// Run only benchmarks matching this substring
        #[arg(long)]
        filter: Option<String>,
        /// Parallel worker count (or RNX_JOBS). Default: available parallelism
        #[arg(long, env = "RNX_JOBS")]
        jobs: Option<usize>,
        /// Build memory cap in bytes; KB/MB/GB suffixes allowed (or RNX_MEMORY_CAP). Default: min(50% RAM, 8GB); 4GB when RAM size is unreadable
        #[arg(long, env = "RNX_MEMORY_CAP", value_parser = crate::parse_memory_cap)]
        memory_cap: Option<u64>,
        /// Write the results as a schema-1 JSON baseline after the run:
        /// `{"schema":1,"benches":[{"name":...,"mean_ns":...,"sd_ns":...,"iters":...}]}`
        #[arg(long = "write-result", value_name = "FILE")]
        write_result: Option<PathBuf>,
        /// Compare against a schema-1 JSON baseline from `--write-result`;
        /// fail when a bench regresses beyond `--compare-tolerance-pct`
        #[arg(long = "compare", value_name = "FILE")]
        compare: Option<PathBuf>,
        /// Regression tolerance for `--compare`, in percent (default 10)
        #[arg(long = "compare-tolerance-pct", value_name = "PCT")]
        compare_tolerance_pct: Option<f64>,
    },
    /// Run package unit tests and integration suites
    Test {
        /// Filter test names containing this substring; a token starting
        /// with `@` selects a workspace project instead (for example
        /// `@std/fs`)
        filter: Vec<String>,
        /// Package selection; repeatable. Accepts member names and
        /// `@<scope>/<name>` spellings
        #[arg(short = 'p', long = "package")]
        package: Vec<String>,
        /// Workspace project selection; repeatable. Supports `*`
        /// wildcards and `!` negation (for example `--project
        /// '@std/*' --project '!@std/app'`)
        #[arg(long = "project")]
        project: Vec<String>,
        /// List the selected tests without running them
        #[arg(long)]
        list: bool,
        /// With `--list`, print the list as schema-1 JSON
        #[arg(long)]
        json: bool,
        /// Exclude tests whose qualified name contains this substring;
        /// repeatable
        #[arg(long = "skip")]
        skip: Vec<String>,
        /// Run every package in the workspace at the current root
        #[arg(long = "workspace")]
        workspace: bool,
        /// Reporter to use; repeatable. One of `spec` (default), `dot`,
        /// `json`, `tap`, `junit`, `github-actions`. Pair with
        /// `--output-file` (same position) to write that report to a file
        /// instead of stdout
        #[arg(long = "reporter", value_name = "NAME")]
        reporter: Vec<String>,
        /// Output file for the reporter at the same position; repeatable
        #[arg(long = "output-file", value_name = "PATH")]
        output_file: Vec<PathBuf>,
        /// Per-file timeout in milliseconds; 0 means unlimited
        #[arg(long = "timeout", value_name = "MS")]
        timeout: Option<u64>,
        /// Rerun a failing test file this many extra times
        #[arg(long = "retries", value_name = "N", default_value_t = 0)]
        retries: usize,
        /// Run only the tests that failed in the stored results
        /// (`.rnx-cache/test-results.json`)
        #[arg(long = "rerun-failed")]
        rerun_failed: bool,
        /// Stop after this many failing tests
        #[arg(long = "bail", value_name = "N")]
        bail: Option<usize>,
        /// Alias for `--bail`
        #[arg(long = "max-failures", value_name = "N")]
        max_failures: Option<usize>,
        /// Shuffle test files and tests within them
        #[arg(long = "shuffle")]
        shuffle: bool,
        /// Shuffle the order of test files
        #[arg(long = "shuffle-files")]
        shuffle_files: bool,
        /// Shuffle the order of tests within each file
        #[arg(long = "shuffle-tests")]
        shuffle_tests: bool,
        /// Seed for `--shuffle` ordering (printed when shuffling)
        #[arg(long = "seed", value_name = "N")]
        seed: Option<u64>,
        /// Write or update snapshot goldens instead of comparing them;
        /// plain runs never write
        #[arg(short = 'u', long = "update-snapshots")]
        update_snapshots: bool,
        /// After the tests, smoke-run each bench block via `rnx bench`
        /// and fail the run when a bench fails to build or run
        #[arg(long = "bench")]
        bench: bool,
        /// Watch for file changes and rerun only the related tests.
        /// Keyboard loop while watching: `h` help, `f` failed only,
        /// `p` file filter, `t` name filter, `w` project filter, `u`
        /// update snapshots, `a`/Enter all, `r` rerun current pattern,
        /// `q` quit. On a non-interactive terminal (pipe, CI) a plain
        /// `rnx test` never watches; `--watch` there runs once unless
        /// `RNX_TEST_WATCH=1` forces the loop for scripted drives
        #[arg(long = "watch")]
        watch: bool,
        /// Run only the tests related to these changed files (the
        /// files themselves plus every test file whose import graph
        /// reaches them); repeatable, takes one or more files per use
        #[arg(long = "related", value_name = "FILE", num_args = 1..)]
        related: Vec<PathBuf>,
        /// Run only the tests related to the files changed since this
        /// git ref (`git diff --name-only <ref>`; untracked files are
        /// not reported by git diff and are ignored)
        #[arg(long = "changed-since", value_name = "REF")]
        changed_since: Option<String>,
        /// Measure interpreter line and function coverage and print a
        /// summary table; also writes `.rnx-cache/coverage/lcov.info`
        /// and `coverage.json` per target package. Coverage implies
        /// the interpreter backend: the JIT backends have no counters
        #[arg(long = "coverage")]
        coverage: bool,
        /// Fail the run when line coverage is below this percent
        /// (for example `--coverage-threshold 80`)
        #[arg(long = "coverage-threshold", value_name = "PCT")]
        coverage_threshold: Option<f64>,
        /// Fail the run when any single file's line coverage is below
        /// this percent
        #[arg(long = "coverage-threshold-per-file", value_name = "PCT")]
        coverage_threshold_per_file: Option<f64>,
        /// Optimization level (0 or 1)
        #[arg(short = 'O', long = "opt-level", default_value = "1", hide = true)]
        opt_level: String,
        /// Differential oracle; not part of the authored workflow
        #[arg(long, default_value = "cranelift", hide = true)]
        backend: String,
        /// Match the filter against the full test name instead of by substring
        #[arg(long)]
        exact: bool,
        /// Do not capture stdout/stderr; print test output immediately
        #[arg(long)]
        nocapture: bool,
        /// CPU feature-set mode (accepted for symmetry with `build`; JIT/interpreter test runs execute host-native code, so it has no effect there). Reads RNX_CPU_VERSIONS when the flag is absent; the flag wins
        #[arg(long = "cpu-versions", value_name = "MODE", env = "RNX_CPU_VERSIONS")]
        cpu_versions: Option<CpuVersionsArg>,
        /// Parallel worker count (or RNX_JOBS). Default: available parallelism
        #[arg(long, env = "RNX_JOBS")]
        jobs: Option<usize>,
        /// Build memory cap in bytes; KB/MB/GB suffixes allowed (or RNX_MEMORY_CAP). Default: min(50% RAM, 8GB); 4GB when RAM size is unreadable
        #[arg(long, env = "RNX_MEMORY_CAP", value_parser = crate::parse_memory_cap)]
        memory_cap: Option<u64>,
    },
    /// Inspect the built-in target descriptors
    Target {
        #[command(subcommand)]
        action: TargetAction,
    },
    /// Install, inspect, verify, and prune target packs (sysroots)
    Sysroot {
        #[command(subcommand)]
        action: SysrootAction,
    },
    /// Inspect and prune the build cache (global content-addressed store plus project pools)
    Cache {
        #[command(subcommand)]
        action: CacheAction,
    },
    /// Remove project build outputs and the project cache
    Clean {
        /// Package selection
        #[arg(short = 'p', long = "package")]
        package: Option<String>,
    },
    /// Generate Rasmalai bindings from C headers
    Bindgen {
        /// Primary C headers to emit bindings from (repeatable)
        #[arg(long)]
        header: Vec<PathBuf>,
        /// Native library name for the generated `from native` import
        #[arg(long)]
        native_lib: String,
        /// Package name (defaults the upstream annotation name)
        #[arg(long)]
        pkg_name: String,
        /// Output directory for `bindgen.rnx` and `bindgen.oci.json`
        #[arg(long)]
        out: PathBuf,
        /// Target triple for preprocessing (default x86_64-unknown-linux-gnu)
        #[arg(long, default_value = "x86_64-unknown-linux-gnu")]
        target: String,
        /// Only emit symbols with one of these prefixes (empty means all)
        #[arg(long)]
        prefix: Vec<String>,
        /// Skip these exact symbol names
        #[arg(long)]
        skip: Vec<String>,
        /// Extra include directories for quoted headers
        #[arg(long)]
        include: Vec<PathBuf>,
        /// Case conversion for emitted wrapper and parameter names (keep, camel, pascal)
        #[arg(long, default_value = "keep")]
        case: String,
        /// Explicit rename of one C symbol (old=new, repeatable; old is the C name)
        #[arg(long)]
        rename: Vec<String>,
        /// Upstream name for the annotation set (defaults to the package name)
        #[arg(long)]
        upstream_name: Option<String>,
        /// Verify the output files are up to date without writing them
        #[arg(long)]
        check: bool,
    },
    /// Run a task from Project.config (local name, or `<package>#<task>` for an exported task in a direct dependency or workspace member)
    Task {
        /// Task reference: `<name>` for a local task or `<package>#<task>`; lists local tasks when omitted
        name: Option<String>,
        /// Package selection for workspace members
        #[arg(short = 'p', long = "package")]
        package: Option<String>,
        /// List local and imported exported tasks with provenance
        #[arg(long)]
        all: bool,
        /// Print the resolved graph and leaf bodies without running
        #[arg(long)]
        explain: bool,
        /// Approve an imported task for this invocation (`<package>#<task>`; repeatable)
        #[arg(long, value_name = "PKG#TASK")]
        allow: Vec<String>,
        /// Ignore the incremental input/output check
        #[arg(long)]
        force: bool,
        /// Rerun the task when the selected package's files change (Ctrl-C to stop)
        #[arg(long)]
        watch: bool,
    },
    /// Generate and check Rust bridge shims (generation only; publishing lives under `publish bridge`)
    Bridge {
        #[command(subcommand)]
        action: BridgeAction,
    },
    /// Print derived permission requirements, grants, and coverage for a project (runs the analyzer per package; report only, always exits 0 unless the project cannot be read)
    Permissions {
        /// Project directory (defaults to the current directory)
        #[arg(value_name = "PROJECT_DIR")]
        path: Option<PathBuf>,
        /// Emit machine-readable JSON instead of text
        #[arg(long)]
        json: bool,
    },
    /// Generate shell completion scripts
    Completions {
        /// Target shell
        #[arg(value_enum)]
        shell: Shell,
    },
    /// Serve a Model Context Protocol (stdio) server exposing the toolchain
    Mcp,
    /// Run a mesh build node daemon, or probe for nodes on the LAN with `--probe`
    Node {
        /// Probe for mesh nodes, print the table (or JSON with `--json`), and exit
        #[arg(long)]
        probe: bool,
        /// Probe collection window in milliseconds
        #[arg(long = "timeout-ms", value_name = "MS")]
        timeout_ms: Option<u64>,
        /// With `--probe`, print schema-1 JSON to stdout instead of the table
        #[arg(long)]
        json: bool,
        /// TCP bind address for the daemon (default `0.0.0.0:0`; the OS picks the port and the startup line prints it)
        #[arg(long, value_name = "ADDR")]
        listen: Option<String>,
        /// UDP discovery endpoint `host:port` instead of broadcast on port 49711 (directed mode for loopback and container nets)
        #[arg(long = "discovery-addr", value_name = "ADDR")]
        discovery_addr: Option<String>,
        /// Chunk storage for the daemon: `ram` (default) discards cached chunks on exit; `disk` persists them in `--storage-dir` across restarts
        #[arg(long, value_parser = ["ram", "disk"], default_value = "ram")]
        storage: String,
        /// Disk chunk store directory (default `~/.cache/rnx/mesh-cas`)
        #[arg(long = "storage-dir", value_name = "PATH")]
        storage_dir: Option<PathBuf>,
        /// RAM cache budget in MiB (default 25% of free RAM at startup, min 64, max 4096)
        #[arg(long = "ram-limit-mb", value_name = "MB")]
        ram_limit_mb: Option<u64>,
        /// Idle seconds before cached chunks are swept (default 600). Disk mode sweeps by file age; ram mode only evicts to its byte budget
        #[arg(long = "idle-ttl", value_name = "SECS")]
        idle_ttl: Option<u64>,
        /// Concurrent build action slots (default half the CPUs, min 1, max 8)
        #[arg(long)]
        slots: Option<u32>,
        /// Node display name (default: hostname)
        #[arg(long)]
        name: Option<String>,
        /// Shared token clients must present in `Hello` (or RNX_MESH_TOKEN)
        #[arg(long, env = "RNX_MESH_TOKEN")]
        token: Option<String>,
        /// Serve plaintext TCP instead of TLS. Explicit opt-out: the connection carries build inputs and outputs with no encryption
        #[arg(long)]
        insecure: bool,
    },
}

/// Target descriptor management
#[derive(Subcommand, Debug, Clone)]
pub enum TargetAction {
    /// List built-in target descriptors, sorted by triple
    List {
        /// Emit a JSON array instead of a table
        #[arg(long)]
        json: bool,
        /// Restrict output to one tier
        #[arg(long, value_parser = parse_tier)]
        tier: Option<u8>,
    },
}

/// Target pack management
#[derive(Subcommand, Debug, Clone)]
pub enum SysrootAction {
    /// Build a sealed target pack from a source sysroot and a runtime archive
    Build {
        /// Target triple
        triple: String,
        /// Source sysroot root (repeatable)
        #[arg(long = "from")]
        from: Vec<PathBuf>,
        /// Runtime archive (defaults to a file in the source sysroot)
        #[arg(long)]
        runtime: Option<PathBuf>,
        /// compiler-rt builtins archive
        #[arg(long)]
        builtins: Option<PathBuf>,
        /// Output pack directory
        #[arg(long)]
        out: PathBuf,
        /// Runtime ABI recorded in the manifest (default 1)
        #[arg(long)]
        abi: Option<u32>,
        /// Dynamic loader path recorded in the manifest
        #[arg(long)]
        loader: Option<String>,
        /// Minimum kernel version recorded in the manifest
        #[arg(long)]
        kernel_min: Option<String>,
        /// glibc baseline recorded in the manifest
        #[arg(long)]
        glibc_baseline: Option<String>,
        /// Prelude package recorded in the manifest
        #[arg(long)]
        prelude: Option<String>,
        /// Replace an existing output directory
        #[arg(long)]
        force: bool,
    },
    /// Push a sealed target pack to an OCI registry
    Publish {
        /// Pack directory (defaults to the current directory)
        dir: Option<PathBuf>,
        /// OCI repository (defaults to RNX_SYSROOT_OCI)
        #[arg(long)]
        repo: Option<String>,
        /// Toolchain version used in the default tag
        #[arg(long)]
        version: Option<String>,
        /// Exact tag, overriding --version
        #[arg(long)]
        tag: Option<String>,
        /// Registry push base URL (defaults to the repository's scheme and host)
        #[arg(long)]
        push_url: Option<String>,
        /// Bearer token (defaults to RNX_OCI_PUSH_TOKEN)
        #[arg(long)]
        token: Option<String>,
        /// Registry username for the token exchange (defaults to RNX_OCI_PUSH_USERNAME)
        #[arg(long)]
        username: Option<String>,
    },
    /// Install a target pack from OCI, or from a local directory with --local
    Add {
        /// Target triple, optionally versioned (`<triple>@<version>`)
        spec: Option<String>,
        /// Install this hand-built pack directory
        #[arg(long)]
        local: Option<PathBuf>,
        /// Assert the expected pack integrity digest (`sha256:<hex>`)
        #[arg(long)]
        digest: Option<String>,
    },
    /// List installed target packs, sorted by triple
    List {
        /// Emit a JSON array instead of a table
        #[arg(long)]
        json: bool,
    },
    /// Print the current pack directory for a triple
    Path {
        /// Target triple
        triple: String,
    },
    /// Rehash an installed pack and validate its manifest
    Verify {
        /// Target triple
        triple: String,
    },
    /// Remove every installed pack for a triple
    Remove {
        /// Target triple
        triple: String,
    },
    /// Drop digests other than the current one
    Prune {
        /// Keep at most this many digests per triple (default 1)
        #[arg(long)]
        keep: Option<usize>,
    },
}

fn parse_tier(value: &str) -> Result<u8, String> {
    match value {
        "1" => Ok(1),
        "2" => Ok(2),
        "3" => Ok(3),
        _ => Err("tier must be 1, 2, or 3".to_string()),
    }
}

#[derive(Subcommand, Debug, Clone)]
pub enum PublishAction {
    /// Stage, verify, and publish prebuilt Rust bridge artifacts as one digest-pinned OCI index
    Bridge {
        /// Target triple to stage and publish (defaults to the host triple for --stage-only, or every v1 target otherwise)
        #[arg(long)]
        target: Option<String>,
        /// Stage the bridge for this target without publishing (for parallel build jobs)
        #[arg(long = "stage-only")]
        stage_only: bool,
        /// Verify a built rust-bridge index directory offline and exit
        #[arg(long = "verify-only", value_name = "DIR")]
        verify_only: Option<PathBuf>,
        /// Record the published index digest in this project's Project.deplock
        #[arg(long)]
        pin: bool,
        /// Bare OCI repo ref (defaults to `rustBridgeArtifacts` in Project.config)
        #[arg(long, env = "RNX_RUST_BRIDGE_OCI")]
        repo: Option<String>,
        /// OCI registry base URL (defaults to RNX_OCI_PUSH_URL or the repo host)
        #[arg(long)]
        push_url: Option<String>,
        /// Registry token (defaults to RNX_OCI_PUSH_TOKEN)
        #[arg(long, env = "RNX_OCI_PUSH_TOKEN")]
        token: Option<String>,
        /// Registry username (defaults to RNX_OCI_PUSH_USERNAME)
        #[arg(long, env = "RNX_OCI_PUSH_USERNAME")]
        username: Option<String>,
        /// Publish only the targets that are staged locally
        #[arg(long)]
        allow_partial: bool,
        /// Assemble and verify locally without pushing
        #[arg(long)]
        dry_run: bool,
    },
}

/// Rust bridge generation commands
#[derive(Subcommand, Debug, Clone)]
pub enum BridgeAction {
    /// Work with the project's shim file (`shims` in Project.config)
    Shim {
        #[command(subcommand)]
        action: ShimAction,
    },
}

#[derive(Subcommand, Debug, Clone)]
pub enum ShimAction {
    /// Validate every `from rust` import in the shim file against rustdoc
    Check,
    /// Append candidate imports for unsupported bridge items (matching the given crate paths, or all) to the shim file
    Draft {
        /// Crate paths or item names to match (empty means all)
        items: Vec<String>,
    },
    /// Print candidate imports for unsupported bridge items without writing files
    Suggest,
}

/// Build cache management
#[derive(Subcommand, Debug, Clone)]
pub enum CacheAction {
    /// Prune least-recently-used entries to the shared cache budget (also removes the old registry/ tree left by previous versions; use `cache gc` for the content-addressed store/)
    Prune {
        /// Total budget in bytes across the global cache pools (default RNX_CACHE_MAX_BYTES or 16 GiB)
        #[arg(long)]
        max_bytes: Option<u64>,
        /// Report what would be pruned without deleting anything
        #[arg(long)]
        dry_run: bool,
        /// Also sweep registered project caches unseen past the orphan grace period
        #[arg(long)]
        projects: bool,
        /// Also GC Cargo target directories whole-hash-dir at a time under the Cargo target lock (bridge target plan in dry-runs, workspace target for real)
        #[arg(long)]
        cargo: bool,
        /// Cargo target directory for `--cargo` (defaults to CARGO_TARGET_DIR or the Cargo workspace `target/` directory)
        #[arg(long = "cargo-target-dir", value_name = "DIR", requires = "cargo")]
        cargo_target_dir: Option<PathBuf>,
    },
    /// GC the content-addressed store (cas/ chunks and pkgs/ trees) by age and size, least-recently-used first
    Gc {
        /// Evict least-recently-used store entries until the store fits this size in MiB
        #[arg(long = "max-size", value_name = "MB")]
        max_size_mb: Option<u64>,
        /// Evict store entries not used within this many days
        #[arg(long = "max-age-days", value_name = "DAYS")]
        max_age_days: Option<u64>,
        /// Report victims and bytes without deleting anything
        #[arg(long)]
        dry_run: bool,
    },
    /// Re-hash store chunks and package sidecars, check object magic, and quarantine corrupt entries
    Verify {
        /// Report corrupt entries without moving them to quarantine
        #[arg(long)]
        dry_run: bool,
    },
    /// Show global and project cache usage from the cached snapshot unless --reconcile is given
    Status {
        /// Print machine-readable JSON instead of the human table
        #[arg(long)]
        json: bool,
        /// Rescan the cache tree, rewrite the snapshot, and drop stale activity entries
        #[arg(long)]
        reconcile: bool,
    },
}

#[cfg(test)]
mod tests {
    use super::{CacheAction, Cli, Command};
    use clap::Parser;
    use std::path::PathBuf;

    #[test]
    fn cpu_versions_flag_parses_on_build_run_test() {
        use super::CpuVersionsArg;
        let get = |args: &[&str]| match Cli::try_parse_from(args).unwrap().command {
            Some(Command::Build { cpu_versions, .. }) => cpu_versions,
            Some(Command::Run { cpu_versions, .. }) => cpu_versions,
            Some(Command::Test { cpu_versions, .. }) => cpu_versions,
            other => panic!("expected build/run/test, got {other:?}"),
        };
        assert_eq!(get(&["rnx", "build"]), None);
        assert_eq!(get(&["rnx", "build", "--cpu-versions", "fat"]), Some(CpuVersionsArg::Fat));
        assert_eq!(
            get(&["rnx", "build", "--cpu-versions", "baseline"]),
            Some(CpuVersionsArg::Baseline)
        );
        assert_eq!(get(&["rnx", "run", "--cpu-versions", "baseline"]), Some(CpuVersionsArg::Baseline));
        assert_eq!(get(&["rnx", "test", "--cpu-versions", "fat"]), Some(CpuVersionsArg::Fat));
        assert!(Cli::try_parse_from(["rnx", "build", "--cpu-versions", "bogus"]).is_err());
        assert_eq!(
            super::resolve_cpu_versions(Some(CpuVersionsArg::Baseline)),
            llvm::codegen::CpuVersions::Baseline
        );
        assert_eq!(super::resolve_cpu_versions(None), llvm::codegen::CpuVersions::from_env());
    }

    fn prune_action(args: &[&str]) -> CacheAction {
        let cli = Cli::try_parse_from(args).unwrap();
        match cli.command {
            Some(Command::Cache { action }) => action,
            other => panic!("expected cache command, got {other:?}"),
        }
    }

    #[test]
    fn cache_prune_cargo_flags_parse_and_default_off() {
        match prune_action(&["rnx", "cache", "prune"]) {
            CacheAction::Prune {
                cargo,
                cargo_target_dir,
                ..
            } => {
                assert!(!cargo);
                assert_eq!(cargo_target_dir, None);
            }
            other => panic!("expected prune, got {other:?}"),
        }
        match prune_action(&[
            "rnx",
            "cache",
            "prune",
            "--cargo",
            "--dry-run",
            "--cargo-target-dir",
            "/tmp/example-target",
        ]) {
            CacheAction::Prune {
                cargo,
                cargo_target_dir,
                dry_run,
                ..
            } => {
                assert!(cargo);
                assert!(dry_run);
                assert_eq!(cargo_target_dir, Some(PathBuf::from("/tmp/example-target")));
            }
            other => panic!("expected prune, got {other:?}"),
        }
        assert!(Cli::try_parse_from(["rnx", "cache", "prune", "--cargo-target-dir", "/tmp/x"]).is_err());
    }

    fn cache_action(args: &[&str]) -> CacheAction {
        let cli = Cli::try_parse_from(args).unwrap();
        match cli.command {
            Some(Command::Cache { action }) => action,
            other => panic!("expected cache command, got {other:?}"),
        }
    }

    #[test]
    fn cache_gc_and_verify_flags_parse() {
        match cache_action(&["rnx", "cache", "gc"]) {
            CacheAction::Gc {
                max_size_mb,
                max_age_days,
                dry_run,
            } => {
                assert_eq!(max_size_mb, None);
                assert_eq!(max_age_days, None);
                assert!(!dry_run);
            }
            other => panic!("expected gc, got {other:?}"),
        }
        match cache_action(&[
            "rnx",
            "cache",
            "gc",
            "--max-size",
            "512",
            "--max-age-days",
            "30",
            "--dry-run",
        ]) {
            CacheAction::Gc {
                max_size_mb,
                max_age_days,
                dry_run,
            } => {
                assert_eq!(max_size_mb, Some(512));
                assert_eq!(max_age_days, Some(30));
                assert!(dry_run);
            }
            other => panic!("expected gc, got {other:?}"),
        }
        match cache_action(&["rnx", "cache", "verify"]) {
            CacheAction::Verify { dry_run } => assert!(!dry_run),
            other => panic!("expected verify, got {other:?}"),
        }
        match cache_action(&["rnx", "cache", "verify", "--dry-run"]) {
            CacheAction::Verify { dry_run } => assert!(dry_run),
            other => panic!("expected verify, got {other:?}"),
        }
    }
}

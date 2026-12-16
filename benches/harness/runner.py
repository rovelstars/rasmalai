#!/usr/bin/env python3
"""Unified multi-language benchmark suite runner.

Runs every benchmark in benches/compute/* and benches/memory/*/ across all
available toolchains (rnx, c, rust, go, node, java, dart). Each configuration
gets one untimed warm-up and `--runs` timed executions. Configurations are
interleaved by run index, so machine load drifts across all of them instead of
landing on one language. Each row records wall, user CPU, system CPU and peak
RSS as medians, plus min/max and the sample count. Builds are cold: one untimed
warm-up primes the OS page cache, then every timed build deletes its output
artifact and uses a fresh compiler cache for rnx and Go.

Results are validated on every timed execution against independently computed
expected values and against the first configuration that produced each key.
Floats use a 1e-12 relative and absolute tolerance. Output goes to
benches/data/benchmarks.json for the website Pareto chart.

Wall time intentionally includes fork/exec/loader startup (see the module
note in measure.c), so every (language, mode) also gets a no-op program
timed through the same measure path. Each row publishes that startup
baseline as `startup_ms` and a startup-corrected figure as
`runtime_corrected_ms` (raw minus baseline, clamped at zero) alongside the
unchanged headline `runtime_ms`.

Toolchains with a real dev/release switch are measured in both: rnx, c,
rust, dart produce two rows each ("rnx dev", "rnx rel"). go, node, and java
have exactly one honest configuration and produce one row apiece.

Usage:
    python3 benches/harness/runner.py --dry-run   # plan only: toolchains, files, matrix
    python3 benches/harness/runner.py [--benches fib,matmul] [--langs rnx,c]
                                      [--runs 5] [--build-runs 3] [--out benches/data/benchmarks.json]
                                      [--rnx PATH] [--cc clang] [--no-rebuild]

Each benchmark program prints `RESULT <key> <value>` lines. `checksum` must
agree across languages (exact for integers, 1e-12 relative tolerance for
floats); `doclen` is exact; `out` is compared byte for byte.

Timing uses os.wait4() rusage via harness/measure.sh; see that wrapper for
the equivalent standalone path.
"""
import argparse
import datetime
import glob
import json
import math
import os
import platform
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

REPO = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
BENCH_DIR = os.path.join(REPO, "benches")
HARNESS_DIR = os.path.join(BENCH_DIR, "harness")
DEFAULT_OUT = os.path.join(BENCH_DIR, "data", "benchmarks.json")


def default_rnx():
    # Prefer an optimized compiler for both release builds and the dev
    # axis; fall back to the debug build with a recorded version string
    # so the provenance stays honest (see versions["rnx_cc"]).
    rel = os.path.join(REPO, "target", "release", "rnx")
    if os.path.isfile(rel) and os.access(rel, os.X_OK):
        return rel
    return os.path.join(REPO, "target", "debug", "rnx")


DEFAULT_RNX = default_rnx()

FLOAT_TOL = 1e-12
FLOAT_KEYS = {"checksum"}

# Values computed independently from the workload definitions, not copied
# from any benchmark program's output. JsonStress uses a sorted-key fixture
# so every serializer emits the same bytes; `out` is generated here rather
# than embedded as a megabyte-long literal.
JSON_OBJ = '{"id":7,"name":"name-7","ok":true,"score":1.5,"tags":["a","b","c"]}'

EXPECTED = {
    "fib": {"checksum": "9227465"},
    "mandelbrot": {"checksum": "27482318"},
    "nbody": {"checksum": "-0.16907985946428"},
    "spectral": {"checksum": "1.274223985629771"},
    "matmul": {"checksum": "15854469120"},
    "binary_trees": {"checksum": "642"},
    "json_stress": {
        "doclen": "1360001",
        "checksum": "491500700",
        "out": "[" + ",".join([JSON_OBJ] * 20000) + "]",
    },
}

REQUIRED_KEYS = {
    "json_stress": {"checksum", "doclen", "out"},
}

BENCHES = [
    {"id": "fib", "dir": "compute/fib", "name": "fib(35)",
     "category": "compute", "float": False,
     "description": "Naive double recursion, call overhead"},
    {"id": "mandelbrot", "dir": "compute/mandelbrot", "name": "mandelbrot 400x400",
     "category": "compute", "float": False,
     "cflags": ["-ffp-contract=off"],
     "description": "Double float loops, branches, 1000 escape iterations"},
    {"id": "nbody", "dir": "compute/nbody", "name": "nbody 100k steps",
     "category": "compute", "float": True,
     "cflags": ["-ffp-contract=off"],
     "description": "sqrt-heavy float arrays, 5 bodies in Benchmarks-Game units"},
    {"id": "spectral", "dir": "compute/spectral", "name": "spectral N=300",
     "category": "compute", "float": True,
     "cflags": ["-ffp-contract=off"],
     "description": "Array traversals and division, 10 power iterations on AtA"},
    {"id": "matmul", "dir": "compute/matmul", "name": "matmul 256x256",
     "category": "compute", "float": False,
     "description": "Integer arrays, nested loops, bounds checks"},
    {"id": "binary_trees", "dir": "memory/binary_trees", "name": "binary trees depth 16",
     "category": "memory", "float": False,
     "description": "Recursive tree allocation and destruction, struct-of-arrays"},
    {"id": "json_stress", "dir": "memory/json_stress", "name": "json stress 20k objects",
     "category": "memory", "float": False,
     "description": "Payload parsing and dynamic map insertion, 5 parse+serialize rounds"},
]

LANGS = ["rnx", "c", "rust", "go", "node", "java", "dart"]

# A chart point is one (language, mode) pair, so a language whose toolchain
# has a real dev/release switch contributes two points - "rnx dev" and
# "rnx rel" - and the tradeoff (fast build, slow run vs slow build, fast
# run) is visible on the scatter instead of implied by one release row.
#
# `dev` is the configuration a programmer edits with: unoptimized codegen,
# no AOT step. `rel` is the shipping configuration. Toolchains with only
# one honest configuration get one mode; no synthetic flags are invented
# to fill the other slot.
MODES = {
    "rnx": ["dev", "rel"],
    "c": ["dev", "rel"],
    "rust": ["dev", "rel"],
    "go": ["rel"],
    "node": ["rel"],
    "java": ["rel"],
    "dart": ["dev", "rel"],
}

# Exact build step per (language, mode), recorded on every result row. For
# C the per-bench float flags are appended at build time.
BUILD = {
    ("rnx", "dev"): "rnx build --debug (LLVM AOT: unoptimized object, debug info, dynamic runtime)",
    ("rnx", "rel"): "rnx build (LLVM AOT: program default<O3> host-cpu, static runtime archive)",
    ("c", "dev"): "clang -O0",
    ("c", "rel"): "clang -O3 -march=native",
    ("rust", "dev"): "rustc (unoptimized, no LTO)",
    ("rust", "rel"): "rustc -C opt-level=3 -C codegen-units=1",
    ("go", "rel"): "go build (only mode: Go always compiles optimized, no dev build exists)",
    ("node", "rel"): "node --check (interpreted, V8 JIT: no compile step exists)",
    ("java", "rel"): "javac (only mode: javac has no -O; HotSpot tiers its own JIT)",
    ("dart", "dev"): "dart compile kernel (portable Kernel AST; VM JIT paid in the run)",
    ("dart", "rel"): "dart compile exe (AOT native)",
}

# What the timed run actually executes, for the modes that do not run a
# linked artifact.
RUN = {
    ("node", "rel"): "node <file>",
    ("dart", "dev"): "dart run <kernel module>",
    ("java", "rel"): "java -cp <classes> <Class>",
}

SRC = {
    "fib": {"rnx": "main.rnx", "c": "fib.c", "rust": "fib.rs", "go": "fib.go",
            "node": "fib.js", "java": "Fib.java", "dart": "fib.dart"},
    "mandelbrot": {"rnx": "main.rnx", "c": "mandelbrot.c", "rust": "mandelbrot.rs",
                   "go": "mandelbrot.go", "node": "mandelbrot.js",
                   "java": "Mandelbrot.java", "dart": "mandelbrot.dart"},
    "nbody": {"rnx": "main.rnx", "c": "nbody.c", "rust": "nbody.rs", "go": "nbody.go",
              "node": "nbody.js", "java": "Nbody.java", "dart": "nbody.dart"},
    "spectral": {"rnx": "main.rnx", "c": "spectral.c", "rust": "spectral.rs",
                 "go": "spectral.go", "node": "spectral.js",
                 "java": "Spectral.java", "dart": "spectral.dart"},
    "matmul": {"rnx": "main.rnx", "c": "matmul.c", "rust": "matmul.rs", "go": "matmul.go",
               "node": "matmul.js", "java": "Matmul.java", "dart": "matmul.dart"},
    "binary_trees": {"rnx": "main.rnx", "c": "binary_trees.c", "rust": "binary_trees.rs",
                     "go": "binary_trees.go", "node": "binary_trees.js",
                     "java": "BinaryTrees.java", "dart": "binary_trees.dart"},
    "json_stress": {"rnx": "main.rnx", "c": "json_stress.c", "rust": "json_stress.rs",
                    "go": "json_stress.go", "node": "json_stress.js",
                    "java": "JsonStress.java", "dart": "json_stress.dart"},
}


def run_timed(argv, cwd):
    """Run argv through measure.sh.

    Returns (rc, stdout, wall_ms, user_ms, sys_ms, peak_kb). The C helper
    fork/execs the target from a tiny parent and reports the child's own
    wait4 rusage as JSON, so no copy-on-write pages leak into max_rss.
    """
    fd, tmppath = tempfile.mkstemp(prefix="bench-out-")
    os.close(fd)
    try:
        proc = subprocess.run(
            [os.path.join(HARNESS_DIR, "measure.sh"), tmppath] + list(argv),
            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
            cwd=cwd, text=True,
        )
        rc, wall_ms, user_ms, sys_ms, peak = 127, 0.0, 0.0, 0.0, 0
        try:
            m = json.loads(proc.stdout.strip().splitlines()[-1])
            rc = int(m["exit_code"])
            wall_ms = float(m["elapsed_ns"]) / 1e6
            user_ms = float(m["user_time_ns"]) / 1e6
            sys_ms = float(m["sys_time_ns"]) / 1e6
            peak = int(m["max_rss_bytes"]) // 1024
        except (ValueError, KeyError, IndexError, TypeError):
            for token in proc.stdout.split():
                if token.startswith("RC="):
                    rc = int(token[3:])
                elif token.startswith("WALL_MS="):
                    wall_ms = float(token[8:])
                elif token.startswith("PEAK_KB="):
                    peak = int(token[8:])
        with open(tmppath) as f:
            out = f.read()
    finally:
        try:
            os.remove(tmppath)
        except OSError:
            pass
    return rc, out, wall_ms, user_ms, sys_ms, peak


def run_simple(argv, cwd, env=None):
    """Run argv, return (rc, stdout, wall_ms); stdout+stderr captured as text."""
    t0 = time.perf_counter()
    proc = subprocess.run(argv, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                          cwd=cwd, text=True, env=env)
    return proc.returncode, proc.stdout, (time.perf_counter() - t0) * 1000.0


def parse_results(stdout):
    vals = {}
    for line in stdout.splitlines():
        line = line.strip()
        if line.startswith("RESULT"):
            parts = line.split(None, 2)
            if len(parts) == 3:
                vals.setdefault(parts[1], []).append(parts[2])
    return vals


def check_agrees(ref, got, is_float=False):
    if ref is None:
        return True
    if is_float:
        try:
            a, b = float(ref), float(got)
        except ValueError:
            return ref == got
        if math.isnan(a) and math.isnan(b):
            return True
        return math.isclose(a, b, rel_tol=FLOAT_TOL, abs_tol=FLOAT_TOL)
    return ref == got


def validate_results(bid, bench, vals, refs):
    """Validate every RESULT value from one execution against expected
    constants and the first observed value for each key. Returns errors."""
    errors = []
    required = set(EXPECTED.get(bid, {})) | REQUIRED_KEYS.get(bid, set()) | {"checksum"}
    for key in sorted(required):
        if not vals.get(key):
            errors.append(f"missing RESULT {key}")
    expected = EXPECTED.get(bid, {})
    for key, got in vals.items():
        is_float = key in FLOAT_KEYS and bench.get("float", False)
        if key in expected and not all(check_agrees(expected[key], g, is_float) for g in got):
            errors.append(f"{key} {got} != expected {expected[key]}")
            continue
        ref = refs.get(key)
        if ref is None:
            refs[key] = got[0]
        elif not all(check_agrees(ref, g, is_float) for g in got):
            errors.append(f"{key} {got} != ref {ref}")
    return errors


def remove_path(path):
    if os.path.isdir(path) and not os.path.islink(path):
        shutil.rmtree(path, ignore_errors=True)
    else:
        try:
            os.remove(path)
        except OSError:
            pass


class Toolchains:
    def __init__(self, args):
        self.rnx = args.rnx
        self.cc = args.cc
        self.tmp = tempfile.mkdtemp(prefix="rnx-bench-")
        self.status = {}
        self.detect()

    def detect(self):
        self.status["rnx"] = self._ok_cmd([self.rnx, "--version"], "rnx")
        self.status["c"] = self._ok_cmd([self.cc, "--version"], "c compiler")
        self.status["rust"] = self._ok_cmd(["rustc", "--version"], "rustc")
        self.status["go"] = self._ok_cmd(["go", "version"], "go")
        self.status["node"] = self._ok_cmd(["node", "--version"], "node")
        self.status["java"] = self._java()
        self.status["dart"] = self._ok_cmd(["dart", "--version"], "dart")

    def _ok_cmd(self, argv, what):
        if shutil.which(argv[0]) is None:
            return (False, f"{what}: {argv[0]} not on PATH")
        try:
            rc, out, _ = run_simple(argv, REPO)
            if rc == 0:
                return (True, f"{what}: {out.strip().splitlines()[0][:80]}")
        except OSError:
            pass
        return (False, f"{what}: {argv[0]} failed to run")

    def _java(self):
        if shutil.which("javac") is not None:
            rc, out, _ = run_simple(["javac", "--version"], REPO)
            if rc == 0:
                return (True, f"javac: {out.strip()[:80]}")
        if shutil.which("java") is not None:
            hello = os.path.join(self.tmp, "Probe.java")
            with open(hello, "w") as f:
                f.write('public class Probe { public static void main(String[] a) { System.out.println("hi"); } }\n')
            rc, out, _ = run_simple(["java", hello], REPO)
            if rc == 0 and "hi" in out:
                return (True, "java single-file mode (no javac)")
            return (False, "java runtime present but broken (single-file probe failed)")
        return (False, "no java/javac on PATH")

    def available(self, lang):
        return self.status.get(lang, (False, "unknown"))[0]

    def version_line(self, lang):
        ok, msg = self.status.get(lang, (False, "unknown"))
        return msg if ok else "unavailable"


def artifact_path(workdir, lang, mode):
    name = f"bench_{lang}_{mode}"
    if lang == "dart" and mode == "dev":
        name += ".dill"
    return os.path.join(workdir, name)


def build_argv(tc, lang, mode, bench, src_path, workdir):
    """The timed build step for this (language, mode), and whether it
    produces the runnable artifact.

    Node has no compile step, so its timed step is a parse check flagged
    artifact=False: the chart must never imply Node compiles anything.
    """
    if lang == "node":
        return ["node", "--check", src_path], False
    if lang == "rnx":
        flags = [] if mode == "rel" else ["--debug"]
        return [tc.rnx, "build"] + flags + [src_path], True
    if lang == "c":
        # Strict IEEE-754 everywhere: -ffp-contract=off on every float
        # bench (mandelbrot, nbody, spectral). All rnx float sources use
        # strict Float, so no implementation gets implicit FMA here.
        opt = ["-O3", "-march=native"] if mode == "rel" else ["-O0"]
        return [tc.cc] + opt + bench.get("cflags", []) + \
            [src_path, "-o", artifact_path(workdir, lang, mode), "-lm"], True
    if lang == "rust":
        opt = ["-C", "opt-level=3", "-C", "codegen-units=1"] if mode == "rel" else []
        return ["rustc", "--edition", "2021"] + opt + \
            [src_path, "-o", artifact_path(workdir, lang, mode)], True
    if lang == "go":
        return ["go", "build", "-o", artifact_path(workdir, lang, mode), src_path], True
    if lang == "java":
        if shutil.which("javac") is not None:
            return ["javac", "-d", workdir, src_path], True
        return None, False
    if lang == "dart":
        sub = "exe" if mode == "rel" else "kernel"
        return ["dart", "compile", sub, src_path, "-o", artifact_path(workdir, lang, mode)], True
    return None, False


def run_argv(tc, lang, mode, src_path, workdir):
    """argv that runs what build_argv produced for this mode."""
    if lang == "dart" and mode == "dev":
        return ["dart", "run", artifact_path(workdir, lang, mode)]
    if lang == "node":
        return ["node", src_path]
    if lang == "java":
        cls = os.path.splitext(os.path.basename(src_path))[0]
        if shutil.which("javac") is not None:
            return ["java", "-cp", workdir, cls]
        return ["java", src_path]
    return [artifact_path(workdir, lang, mode)]


NOOP_SRC = {
    "rnx": ("noop.rnx", "fn Main(): Int { return 0; }\n"),
    "c": ("noop.c", "int main(void) { return 0; }\n"),
    "rust": ("noop.rs", "fn main() {}\n"),
    "go": ("noop.go", "package main\n\nfunc main() {}\n"),
    "node": ("noop.js", "\n"),
    "java": ("Noop.java", "public class Noop { public static void main(String[] args) {} }\n"),
    "dart": ("noop.dart", "void main() {}\n"),
}


def startup_baseline(tc, lang, mode, runs, cache):
    """Median wall ms of a no-op program for (lang, mode), timed through
    run_timed exactly like a bench row, so fork/exec/loader/runtime startup
    is measured on the same path the raw numbers use.

    Built once per (lang, mode) and cached in `cache`; returns None when the
    no-op cannot be built or run, in which case callers fall back to the raw
    number for the corrected column.
    """
    key = (lang, mode)
    if key in cache:
        return cache[key]
    result = None
    filename, content = NOOP_SRC[lang]
    workdir = os.path.join(tc.tmp, "startup", lang, mode)
    os.makedirs(workdir, exist_ok=True)
    src = os.path.join(workdir, filename)
    with open(src, "w") as f:
        f.write(content)
    argv = None
    if lang == "node":
        argv = ["node", src]
    else:
        cfg, _artifact = build_argv(tc, lang, mode, {}, src, workdir)
        if cfg is not None:
            rc, out, _ = run_simple(cfg, REPO)
            if rc == 0:
                if lang == "rnx":
                    real = None
                    for line in out.splitlines():
                        line = line.strip()
                        if line.startswith("artifact: "):
                            real = line[len("artifact: "):].removesuffix(" (fresh)").strip()
                    if real and os.path.isfile(real):
                        shutil.copy(real, artifact_path(workdir, lang, mode))
                        argv = run_argv(tc, lang, mode, src, workdir)
                else:
                    argv = run_argv(tc, lang, mode, src, workdir)
    if argv is not None:
        walls = []
        ok = True
        for i in range(runs + 1):
            rc, _out, wall, _user, _sys, _peak = run_timed(argv, REPO)
            if rc != 0:
                ok = False
                break
            if i > 0:
                walls.append(wall)
        if ok and walls:
            result = statistics.median(walls)
    cache[key] = result
    tag = f"{lang} {mode}"
    if result is None:
        print(f"  startup baseline {tag}: unavailable (corrected column falls back to raw)")
    else:
        print(f"  startup baseline {tag}: {result:.1f} ms (no-op, median of {runs})")
    return result


def artifact_ready(lang, mode, src, workdir):
    if lang == "node":
        return True
    if lang == "java" and shutil.which("javac") is None:
        return True
    if lang == "java":
        cls = os.path.splitext(os.path.basename(src))[0] + ".class"
        return os.path.isfile(os.path.join(workdir, cls))
    return os.path.isfile(artifact_path(workdir, lang, mode))


def build_cleanup(lang, mode, src, workdir, cache_index=None):
    """Paths removed before each timed build so the build is cold.

    The rnx project cache lives next to the source, not in the workdir, so
    it is deleted explicitly. Go gets a fresh GOCACHE per timed build.
    """
    paths = []
    if lang == "rnx":
        paths.append(os.path.join(os.path.dirname(src), ".rnx-cache"))
    if lang == "java" and shutil.which("javac") is not None:
        paths.extend(glob.glob(os.path.join(workdir, "*.class")))
    if lang != "node":
        paths.append(artifact_path(workdir, lang, mode))
    env = None
    if lang == "go" and cache_index is not None:
        env = os.environ.copy()
        env["GOCACHE"] = os.path.join(workdir, f"gocache-{cache_index}")
        remove_path(env["GOCACHE"])
    return paths, env


def time_build(argv, cwd, runs, cleanup):
    """Median ms of cold builds. The untimed warm-up primes the OS page
    cache; each timed build starts without its output and compiler cache.
    Returns (ms, None, last_stdout) or (None, error text, last_stdout)."""
    rc, msg, _ = run_simple(argv, cwd)
    if rc != 0:
        return None, msg[-1500:], msg
    walls = []
    last_out = msg
    for i in range(runs):
        paths, env = cleanup(i)
        for path in paths:
            remove_path(path)
        rc, msg, ms = run_simple(argv, cwd, env=env)
        last_out = msg
        if rc != 0:
            return None, msg[-1500:], last_out
        walls.append(ms)
    return statistics.median(walls), None, last_out


def main():
    ap = argparse.ArgumentParser(description="Unified multi-language benchmark runner")
    ap.add_argument("--dry-run", action="store_true", help="print plan and exit")
    ap.add_argument("--benches", default=",".join(b["id"] for b in BENCHES))
    ap.add_argument("--langs", default=",".join(LANGS))
    ap.add_argument("--runs", type=int, default=5, help="timed runs per config (plus 1 warm-up)")
    ap.add_argument("--build-runs", type=int, default=3, help="timed builds per config (plus 1 warm-up)")
    ap.add_argument("--out", default=DEFAULT_OUT)
    ap.add_argument("--rnx", default=DEFAULT_RNX)
    ap.add_argument("--cc", default="clang" if shutil.which("clang") else "gcc")
    ap.add_argument("--no-rebuild", action="store_true",
                    help="reuse artifacts already in workdirs; skip build timing")
    args = ap.parse_args()

    benches = [b for b in BENCHES if b["id"] in args.benches.split(",")]
    langs = [l for l in args.langs.split(",") if l in LANGS]
    tc = Toolchains(args)

    print("# Benchmark plan")
    print(f"# repo: {REPO}")
    for lang in LANGS:
        ok, msg = tc.status[lang]
        print(f"#   [{('OK ' if ok else 'SKIP')}] {lang}: {msg}")
    missing_files = []
    for b in benches:
        for lang in langs:
            if not tc.available(lang):
                continue
            src = os.path.join(BENCH_DIR, b["dir"], SRC[b["id"]][lang])
            if not os.path.isfile(src):
                missing_files.append(src)
    if missing_files:
        print("# MISSING sources:")
        for f in missing_files:
            print(f"#   {f}")
        return 2
    print(f"# benches: {', '.join(b['id'] for b in benches)}")
    print(f"# langs: {', '.join(langs)} (runnable: {', '.join(l for l in langs if tc.available(l))})")
    if args.dry_run:
        print("# dry-run: plan valid, no builds executed.")
        return 0

    try:
        with open("/proc/cpuinfo") as f:
            cpu = next((l.split(":", 1)[1].strip() for l in f if "model name" in l), "unknown")
    except OSError:
        cpu = platform.processor() or "unknown"

    failures = []
    startup_cache = {}
    data = {
        "system": {
            "cpu": cpu,
            "os": platform.system(),
            "date": datetime.date.today().isoformat(),
        },
        "versions": {lang: tc.version_line(lang) for lang in langs},
        "rnx_compiler": "release" if "/release/" in args.rnx else "debug",
        "startup_baseline_ms": {},
        "benchmarks": {},
    }

    for b in benches:
        bid = b["id"]
        print(f"\n## {bid}", flush=True)
        configs = []
        refs = {}
        for lang in langs:
            if not tc.available(lang):
                print(f"  {lang}: skipped ({tc.status[lang][1]})")
                continue
            src = os.path.join(BENCH_DIR, b["dir"], SRC[bid][lang])
            workdir = os.path.join(tc.tmp, bid, lang)
            os.makedirs(workdir, exist_ok=True)
            for mode in MODES[lang]:
                tag = f"{lang} {mode}"
                cfg, artifact = build_argv(tc, lang, mode, b, src, workdir)
                build_ms = 0.0
                if cfg is not None:
                    if args.no_rebuild:
                        if not artifact_ready(lang, mode, src, workdir):
                            failures.append(f"{bid}/{tag}: --no-rebuild but artifact is missing")
                            print(f"  {tag}: ARTIFACT MISSING (--no-rebuild)")
                            continue
                        print(f"  {tag}: reuse existing artifact (--no-rebuild)")
                    else:
                        def cleanup(index, lang=lang, mode=mode, src=src, workdir=workdir):
                            return build_cleanup(lang, mode, src, workdir, index)

                        build_ms, err, build_out = time_build(cfg, REPO, args.build_runs, cleanup)
                        if build_ms is None:
                            failures.append(f"{bid}/{tag}: {err}")
                            print(f"  {tag}: BUILD FAIL")
                            continue
                        if lang == "rnx":
                            # rnx chooses its own output path under .rnx-cache and
                            # prints `artifact: <path>`; use the last timed
                            # build's stdout and stage a copy at the path
                            # run_argv expects.
                            real = None
                            for line in build_out.splitlines():
                                line = line.strip()
                                if line.startswith("artifact: "):
                                    real = line[len("artifact: "):].removesuffix(" (fresh)").strip()
                            if not real or not os.path.isfile(real):
                                failures.append(f"{bid}/{tag}: artifact resolve failed")
                                print(f"  {tag}: BUILD FAIL")
                                continue
                            shutil.copy(real, artifact_path(workdir, lang, mode))
                configs.append({
                    "lang": lang, "mode": mode, "tag": tag,
                    "argv": run_argv(tc, lang, mode, src, workdir),
                    "src": src, "workdir": workdir,
                    "build_ms": build_ms, "artifact": artifact, "bad": False,
                    "samples": [],
                })

        for cfg in configs:
            cfg["startup_ms"] = startup_baseline(
                tc, cfg["lang"], cfg["mode"], args.runs, startup_cache)

        for run in range(args.runs + 1):
            for cfg in configs:
                if cfg["bad"]:
                    continue
                tag = f"{bid}/{cfg['tag']}"
                rc, out, wall, user, sys_ms, peak = run_timed(cfg["argv"], REPO)
                if rc != 0:
                    failures.append(f"{tag}: exit {rc}\n{out[-1000:]}")
                    print(f"  {cfg['tag']}: RUN FAIL (exit {rc})")
                    cfg["bad"] = True
                    continue
                errors = validate_results(bid, b, parse_results(out), refs)
                if errors:
                    failures.extend(f"{tag}: {e}" for e in errors)
                    print(f"  {cfg['tag']}: RESULT MISMATCH ({errors[0]})")
                    cfg["bad"] = True
                    continue
                if run > 0:
                    cfg["samples"].append((wall, user, sys_ms, peak))

        results = []
        for cfg in configs:
            if cfg["bad"] or not cfg["samples"]:
                continue
            walls = [s[0] for s in cfg["samples"]]
            users = [s[1] for s in cfg["samples"]]
            syses = [s[2] for s in cfg["samples"]]
            peaks = [s[3] for s in cfg["samples"]]
            runtime = statistics.median(walls)
            peak_mb = statistics.median(peaks) / 1024.0
            tag = cfg["tag"]
            startup = cfg.get("startup_ms")
            corrected = runtime if startup is None else max(runtime - startup, 0.0)
            if startup is None:
                print(f"  {tag}: {runtime:.1f} ms / {peak_mb:.1f} MB / build {cfg['build_ms']:.1f} ms"
                      f" (startup baseline unavailable; corrected = raw)")
            else:
                print(f"  {tag}: {runtime:.1f} ms (startup-corrected {corrected:.1f} ms,"
                      f" startup {startup:.1f} ms) / {peak_mb:.1f} MB / build {cfg['build_ms']:.1f} ms")
            desc = BUILD[(cfg["lang"], cfg["mode"])]
            if cfg["lang"] == "c" and b.get("cflags"):
                desc = desc + " " + " ".join(b["cflags"])
            results.append({
                "lang": cfg["lang"],
                "mode": cfg["mode"],
                "label": tag,
                "runtime_ms": round(runtime, 1),
                "startup_ms": None if startup is None else round(startup, 1),
                "runtime_corrected_ms": round(corrected, 1),
                "user_ms": round(statistics.median(users), 1),
                "sys_ms": round(statistics.median(syses), 1),
                "min_ms": round(min(walls), 1),
                "max_ms": round(max(walls), 1),
                "runs": len(walls),
                "peak_rss_mb": round(peak_mb, 1),
                "build_ms": round(cfg["build_ms"], 1),
                "build": desc,
                "run": RUN.get((cfg["lang"], cfg["mode"]), "linked artifact from the build step"),
                "artifact": cfg["artifact"],
            })
        data["benchmarks"][bid] = {
            "name": f"{b['name']}",
            "category": b["category"],
            "description": b["description"],
            "results": results,
        }

    data["startup_baseline_ms"] = {
        f"{lang} {mode}": (None if v is None else round(v, 1))
        for (lang, mode), v in sorted(startup_cache.items())
    }

    os.makedirs(os.path.dirname(args.out), exist_ok=True)
    with open(args.out, "w") as f:
        json.dump(data, f, indent=2)
        f.write("\n")
    print(f"\nwrote {args.out}")

    ok = True
    for bid, bench in data["benchmarks"].items():
        seen = set()
        for r in bench["results"]:
            tag = f"{bid}/{r['label']}"
            for k in ("runtime_ms", "user_ms", "sys_ms", "min_ms", "max_ms",
                      "peak_rss_mb", "build_ms"):
                v = r[k]
                if not isinstance(v, (int, float)) or not math.isfinite(v) or v < 0:
                    failures.append(f"{tag}: invalid {k}={v!r}")
                    ok = False
            if not isinstance(r["runs"], int) or r["runs"] < 1:
                failures.append(f"{tag}: invalid runs={r['runs']!r}")
                ok = False
            if not (r["min_ms"] <= r["runtime_ms"] <= r["max_ms"]):
                failures.append(f"{tag}: median outside min/max")
                ok = False
            startup_v = r.get("startup_ms")
            if startup_v is not None and (
                    not isinstance(startup_v, (int, float))
                    or not math.isfinite(startup_v) or startup_v < 0):
                failures.append(f"{tag}: invalid startup_ms={startup_v!r}")
                ok = False
            corrected_v = r.get("runtime_corrected_ms")
            if (not isinstance(corrected_v, (int, float))
                    or not math.isfinite(corrected_v) or corrected_v < 0
                    or corrected_v > r["runtime_ms"] + 1e-9):
                failures.append(f"{tag}: invalid runtime_corrected_ms={corrected_v!r}")
                ok = False
            if r["mode"] not in ("dev", "rel"):
                failures.append(f"{tag}: mode must be dev or rel")
                ok = False
            if r["label"] in seen:
                failures.append(f"{tag}: duplicate label")
                ok = False
            seen.add(r["label"])
            for k in ("build", "run"):
                if not isinstance(r.get(k), str) or not r[k]:
                    failures.append(f"{tag}: missing {k} provenance")
                    ok = False
            if not isinstance(r.get("artifact"), bool):
                failures.append(f"{tag}: missing artifact flag")
                ok = False
            if r["build_ms"] == 0 and r["artifact"] and not args.no_rebuild:
                failures.append(f"{tag}: build_ms 0 for a config that builds an artifact")
                ok = False
    if failures:
        print("\n## FAILURES")
        for f in failures:
            print(f"- {f}")
        return 1
    if not ok:
        return 1
    print("all RESULT values and numeric fields validated.")
    return 0


if __name__ == "__main__":
    sys.exit(main())

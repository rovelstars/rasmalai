#!/usr/bin/env python3
"""Compiler-throughput corpus: time `rnx build --time-passes` per phase.

Builds a fixed corpus (hello, fib, matmul, json_stress, and a synthetic
large module) cold, once per run in a fresh temp directory, and reports
the median wall time and per-pass milliseconds with per-pass peak RSS
(the peakMB column of the pass summary). This measures the compiler
itself, unlike harness/runner.py which measures generated programs.

Usage:
    python3 benches/compiler/throughput.py [--runs 3] [--rnx PATH]
        [--extra-flag FLAG ...] [--json OUT]

RNX_VENDOR_DIR defaults to compiler/stdlib/src (the value
.cargo/config.toml sets for cargo-driven runs) so builds serve the
bundled stdlib locally instead of contacting a registry.
"""

import argparse
import json
import os
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]

HELLO = 'fn Main(): Int {\n    println!("hello");\n    return 0;\n}\n'

PASS_LINE = re.compile(
    r"^([A-Za-z_][\w]*)\s+(\d+(?:\.\d+)?)\s+(\d+(?:\.\d+)?)%(?:\s+(\S+))?\s*$"
)
TOTAL_LINE = re.compile(r"^total\s+(\d+(?:\.\d+)?)")


def large_module(nfuncs):
    parts = []
    for i in range(nfuncs):
        parts.append(
            f"fn f{i}(): Int {{\n"
            f"    let x = {i};\n"
            f"    let mut s = 0;\n"
            f"    let mut k = 0;\n"
            f"    while k < 16 {{\n"
            f"        s = s + x + k;\n"
            f"        k = k + 1;\n"
            f"    }}\n"
            f"    return s;\n"
            f"}}\n"
        )
    parts.append(
        "fn Main(): Int {\n"
        "    println!(\"RESULT checksum\", f0() + f1());\n"
        "    return 0;\n"
        "}\n"
    )
    return "".join(parts)


def corpus(nfuncs):
    return [
        ("hello", None, HELLO),
        ("fib", REPO / "benches/compute/fib/main.rnx", None),
        ("matmul", REPO / "benches/compute/matmul/main.rnx", None),
        ("json_stress", REPO / "benches/memory/json_stress/main.rnx", None),
        ("large", None, large_module(nfuncs)),
    ]


def parse_passes(stderr_text):
    passes = {}
    total = None
    for raw in stderr_text.splitlines():
        line = raw.strip()
        m = TOTAL_LINE.match(line)
        if m:
            total = float(m.group(1))
            continue
        m = PASS_LINE.match(line)
        if m and m.group(1) != "pass":
            entry = {"ms": float(m.group(2))}
            peak = m.group(4)
            if peak and peak != "-":
                try:
                    entry["peak_mb"] = float(peak)
                except ValueError:
                    pass
            passes[m.group(1)] = entry
    return passes, total


def build_once(rnx, source_path, extra_flags, env):
    with tempfile.TemporaryDirectory(prefix="rnx-throughput-") as td:
        work = Path(td)
        target = work / source_path.name
        shutil.copyfile(source_path, target)
        argv = [str(rnx), "build", "--time-passes", *extra_flags, str(target)]
        started = time.perf_counter()
        proc = subprocess.run(
            argv,
            cwd=work,
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            timeout=900,
        )
        wall_ms = (time.perf_counter() - started) * 1000.0
        if proc.returncode != 0:
            raise RuntimeError(
                f"build failed rc={proc.returncode} argv={argv}\n"
                f"stdout:\n{proc.stdout}\nstderr:\n{proc.stderr}"
            )
        passes, total = parse_passes(proc.stderr)
        return {"wall_ms": wall_ms, "total_ms": total, "passes": passes}


def median_of(values):
    vals = [v for v in values if v is not None]
    return statistics.median(vals) if vals else None


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--runs", type=int, default=3)
    ap.add_argument("--rnx", default=str(REPO / "target/release/rnx"))
    ap.add_argument("--large-fns", type=int, default=800)
    ap.add_argument("--extra-flag", action="append", default=[])
    ap.add_argument("--json", default=None)
    ap.add_argument("--only", default=None,
                    help="comma-separated corpus names to run")
    args = ap.parse_args()

    rnx = Path(args.rnx)
    if not rnx.is_file():
        print(f"error: rnx binary not found at {rnx} "
              f"(build it or pass --rnx)", file=sys.stderr)
        return 2
    rnx = rnx.resolve()

    env = dict(os.environ)
    env.setdefault("RNX_VENDOR_DIR", str(REPO / "compiler/stdlib/src"))

    wanted = set(args.only.split(",")) if args.only else None
    results = {}
    for name, path, generated in corpus(args.large_fns):
        if wanted is not None and name not in wanted:
            continue
        runs = []
        with tempfile.TemporaryDirectory(prefix="rnx-throughput-src-") as td:
            src_dir = Path(td)
            if generated is not None:
                source = src_dir / f"{name}.rnx"
                source.write_text(generated)
            else:
                source = src_dir / path.name
                shutil.copyfile(path, source)
            for _ in range(args.runs):
                runs.append(build_once(rnx, source, args.extra_flag, env))

        phase_names = []
        for run in runs:
            for phase in run["passes"]:
                if phase not in phase_names:
                    phase_names.append(phase)
        summary = {"wall_ms": median_of([r["wall_ms"] for r in runs]),
                   "total_ms": median_of([r["total_ms"] for r in runs]),
                   "phases": {}}
        for phase in phase_names:
            summary["phases"][phase] = {
                "ms": median_of([r["passes"].get(phase, {}).get("ms")
                                 for r in runs]),
                "peak_mb": median_of([r["passes"].get(phase, {}).get("peak_mb")
                                      for r in runs]),
            }
        results[name] = summary

        print(f"\n== {name} ({args.runs} runs, median) ==")
        print(f"  {'wall':<14} {summary['wall_ms']:.1f} ms")
        if summary["total_ms"] is not None:
            print(f"  {'total':<14} {summary['total_ms']:.3f} ms")
        for phase, vals in summary["phases"].items():
            peak = vals["peak_mb"]
            peak_text = f"{peak:.2f} MB" if peak is not None else "-"
            print(f"  {phase:<14} {vals['ms']:.3f} ms  peak {peak_text}")

    if args.json:
        out = Path(args.json)
        out.write_text(json.dumps(
            {"rnx": str(rnx), "runs": args.runs, "results": results},
            indent=2))
        print(f"\nwrote {out}")
    return 0


if __name__ == "__main__":
    sys.exit(main())

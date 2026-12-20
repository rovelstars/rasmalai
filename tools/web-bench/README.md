# Web server benchmark harness

Fair same-machine comparison of the rnx `@std/webserver` AOT server against
Go `net/http`, Rust axum, Node `http`, Bun `serve`, and nginx. The full
methodology, results, and ranking are in `WEB_BENCHMARK_REPORT.md`, kept next
to this repository checkout rather than inside it
(`../../../WEB_BENCHMARK_REPORT.md` from this file in the current workspace
layout). Raw per-run oha JSON and summary files are in `results/`.

## Build the peers

```sh
# rnx (from the rasmalai_github repo root)
RNX_VENDOR_DIR="$PWD/compiler/stdlib/src" ./target/release/rnx build \
  --context tools/web-bench/rnx-server tools/web-bench/rnx-server/main.rnx

go build -C tools/web-bench/go-server -o server .
cargo build --release --manifest-path tools/web-bench/rust-server/Cargo.toml
```

Node, Bun, and nginx need no build step.

## Run

```sh
RNX_VENDOR_DIR="$PWD/compiler/stdlib/src" ./target/release/rnx run tools/web-bench/bench.rnx -- screen     # quick plaintext c=64 screen
RNX_VENDOR_DIR="$PWD/compiler/stdlib/src" ./target/release/rnx run tools/web-bench/bench.rnx -- full       # full matrix (about 20 minutes)
RNX_VENDOR_DIR="$PWD/compiler/stdlib/src" ./target/release/rnx run tools/web-bench/bench.rnx -- memory     # idle keep-alive memory
RNX_VENDOR_DIR="$PWD/compiler/stdlib/src" ./target/release/rnx run tools/web-bench/bench.rnx -- coldstart  # cold start to first response
RNX_VENDOR_DIR="$PWD/compiler/stdlib/src" ./target/release/rnx run tools/web-bench/bench.rnx -- sizes      # artifact sizes
```

Servers are pinned with `taskset` (1-core and 4-core modes) and `oha` is
pinned to disjoint physical cores. Runs are sequential. Ports: 18911.

CPU masks are derived at startup from sysfs topology
(`package_id`/`core_id`, falling back to `thread_siblings_list`): one
representative CPU per physical core, split into a server half and a load
half, with an assertion that the two sets are disjoint. The harness refuses
to run a mode it cannot prove disjoint instead of assuming adjacent-SMT
numbering. 4-core mode needs 8 physical cores (4 server + 4 load); on a
machine with fewer cores 1-core mode uses one server core and the rest for
the load generator, and 4-core mode exits with an error. On the machine
this harness was written for (8 physical cores, SMT pairs (0,1), (2,3),
...) that gives CPU 0 for the 1-core server and 2,4,6,8,10,12,14 for oha,
and 0,2,4,6 / 8,10,12,14 in 4-core mode, as before.

Each oha row records the load generator's own CPU time
(`loadgen_cpu_s`, from the wait4 rusage of the oha run via
`benches/harness/measure.sh`), cores used,
and utilization of the pinned load CPUs (`loadgen_util_pct`). The harness
prints a warning and marks `loadgen_saturated` when oha reaches 85 percent
of its pinned capacity; treat those rows as possibly client-capped. Rows
saved before this measurement have no loadgen fields, and claims that oha
was not the bottleneck do not cover them.

Cold start polls every 0.2 ms with the polling process pinned to a loadgen
CPU (never the 1-core server CPU; the harness re-execs itself under
`taskset` to get that pinning), and records every launch plus median,
min, max, and spread. One HTTP connect is still part of the measured time,
and the rnx poller's connect path adds overhead the old Python poller did
not have, so absolute cold-start times from `bench.rnx` run higher than
from the Python harness. Medians differing by less than 2 ms should not
be ranked against each other. Runs saved before this change polled every 2 ms from an unpinned
client; gaps under 2 ms in those runs (for example rnx 7.01 ms against Go
6.53 ms in the first report tables) are within one poll interval.

Result labels are explicit. `full` writes `results/bench-<label>.json` and
`results/bench-<label>-json.json`; `memory` and `coldstart` write
`results/idle-memory-<label>.json` and `results/cold-start-<label>.json`.
The label is `BENCH_LABEL` when set, otherwise the default label for `full`
and a UTC timestamp for `memory`/`coldstart`. Existing result files are
not overwritten unless `BENCH_OVERWRITE=1`, so the files a saved baseline
was aggregated from stay intact. The idle-memory stage also verifies every
held socket is still open before sampling each level and fails the run
instead of publishing a figure diluted by connections a server evicted.

## Peer baseline (measured once, reused)

Peer scores are measured once with a full `--peers=run` run and saved in
`peer-baseline.json` (methodology, server versions, machine info, and
per-peer medians, with provenance pointing at the raw `results/` files it
was aggregated from). Later rnx optimization passes do not rebuild or
rerun the peers; they run rnx only and merge the saved baseline:

```sh
BENCH_LABEL=passN RNX_VENDOR_DIR="$PWD/compiler/stdlib/src" ./target/release/rnx run tools/web-bench/bench.rnx -- full --peers=saved
BENCH_LABEL=passN RNX_VENDOR_DIR="$PWD/compiler/stdlib/src" ./target/release/rnx run tools/web-bench/bench.rnx -- memory --peers=saved
BENCH_LABEL=passN RNX_VENDOR_DIR="$PWD/compiler/stdlib/src" ./target/release/rnx run tools/web-bench/bench.rnx -- coldstart --peers=saved
```

`--peers=saved` writes `results/bench-<label>.json` (rnx rows) plus
`results/bench-<label>-combined.json` (rnx rows with the peer baseline
medians merged in). `--peers=none` is the same rnx-only run without the
merge. Regenerate `peer-baseline.json` only on a deliberate full
revalidation, then rebuild it from the labeled raw files:

```sh
BENCH_LABEL=passN RNX_VENDOR_DIR="$PWD/compiler/stdlib/src" ./target/release/rnx run tools/web-bench/bench.rnx -- full --peers=run
BENCH_LABEL=passN RNX_VENDOR_DIR="$PWD/compiler/stdlib/src" ./target/release/rnx run tools/web-bench/bench.rnx -- memory --peers=run
BENCH_LABEL=passN RNX_VENDOR_DIR="$PWD/compiler/stdlib/src" ./target/release/rnx run tools/web-bench/bench.rnx -- coldstart --peers=run
RNX_VENDOR_DIR="$PWD/compiler/stdlib/src" ./target/release/rnx run tools/web-bench/bench.rnx -- aggregate passN
```

`aggregate <label>` reads `results/bench-<label>.json` and
`results/bench-<label>-json.json`, plus `results/idle-memory-<label>.json`
and `results/cold-start-<label>.json` when present (the older unlabeled
`idle-memory.json`/`cold-start.json` are still accepted as fallbacks,
override with `--idle=`/`--cold=`), computes medians/min/max per cell in
peer order, and writes `peer-baseline.json` (`--output=` to write
elsewhere). Machine, versions, peer configs, and provenance notes are
carried forward from the existing baseline when present, so update them
by hand on a revalidation if versions changed. Reports using `--peers=saved`
must disclose that peer numbers are the saved baseline, not a same-session
rerun, and must not present cross-session cold-start or memory ranks as
exact.

`peer-baseline.json` is tracked in git as a curated one-time reference
baseline, on purpose, while `results/` stays gitignored (see `.gitignore`).
That is an explicit exception to the usual rule against committing
generated data: the raw per-run files are large and local to the machine
that ran them, and the saved medians are the reference later rnx-only
passes compare against. The cost is that a fresh checkout cannot
regenerate the baseline from nothing; it can only rebuild it from labeled
raw files left on disk, which `aggregate` now does deterministically.
Provenance notes in the file record the known defects in the current
baseline (CRIT-0405): the nginx 5,000-connection idle-memory level was
measured under the old `worker_connections 4096` cap and is marked invalid
there, and the Node rows were measured with `--max-old-space-size=512`,
a flag since removed from `bench.rnx` (Node now runs at its default heap
limit) without rerunning the peers.

Remaining limitations, stated plainly: peers always run in the same fixed
order (rnx first), servers inherit the operator's environment apart from
`PORT`/`WORKERS`/`GOMAXPROCS` overrides, and the rnx server in the saved
runs omitted the `Date` header every peer sends (see the benchmark
report errata). Fixing the first two is left for a future revalidation;
the third is a stdlib change, outside this harness.

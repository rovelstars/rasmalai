#!/usr/bin/env python3
"""Fair web-server benchmark harness.

Runs each peer server pinned to fixed CPUs, drives it with oha pinned to
disjoint CPUs, and records throughput, latency percentiles, CPU time and
PSS/RSS memory. All runs are sequential on an otherwise idle machine.

Usage:
  bench.py screen     quick baseline (plaintext, 1-core, c=64, 3 trials, 3s)
  bench.py full       full matrix (see PLAN below)
  bench.py memory     idle-connection memory (100/1000/5000) per peer
  bench.py coldstart  cold start to first correct response, 7 launches
  bench.py sizes      binary sizes (already-built artifacts)
  bench.py aggregate <label> [--output=PATH] [--idle=FILE] [--cold=FILE]
                      rebuild peer-baseline.json from labeled results

Peer selection with --peers=<mode> (full/screen/memory/coldstart/sizes):
  --peers=run     measure every peer (default; the fair full run)
  --peers=saved   measure rnx only, then merge the saved peer scores
                  from peer-baseline.json (see that file for provenance)
  --peers=none    measure rnx only, no peer merge

For rnx-only passes use e.g.:
  BENCH_LABEL=passN python3 bench.py full --peers=saved
which writes results/bench-<label>.json (rnx rows),
results/bench-<label>-combined.json (rnx rows + peer baseline medians),
and per-run oha JSON under results/.

Result labels are explicit. Memory and cold-start stages write
results/idle-memory-<label>.json and results/cold-start-<label>.json,
where <label> is BENCH_LABEL when set and otherwise a UTC timestamp.
Existing result files are not overwritten unless BENCH_OVERWRITE=1.
Regenerate peer-baseline.json only on a deliberate --peers=run
revalidation, with bench.py aggregate <label>.

Raw per-run oha JSON is kept under results/.
"""

import json
import platform
import re
from datetime import datetime, timezone
import os
import resource
import signal
import socket
import statistics
import subprocess
import sys
import time
import urllib.request

ROOT = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.abspath(os.path.join(ROOT, "..", ".."))
RESULTS = os.path.join(ROOT, "results")
PORT = 18911
BASE = f"http://127.0.0.1:{PORT}"

def _expand_cpu_list(text):
    out = set()
    for part in text.strip().split(","):
        part = part.strip()
        if not part:
            continue
        if "-" in part:
            lo, hi = part.split("-", 1)
            out.update(range(int(lo), int(hi) + 1))
        else:
            out.add(int(part))
    return out


def parse_cpu_set(text):
    return _expand_cpu_list(text)


def _read_int(path):
    with open(path) as f:
        return int(f.read().strip())


def physical_core_reps():
    base = "/sys/devices/system/cpu"
    groups = {}
    try:
        names = os.listdir(base)
    except OSError as e:
        raise SystemExit(f"cannot derive CPU topology from sysfs ({e}); refusing to guess SMT numbering") from e
    cpus = sorted(
        int(m.group(1))
        for name in names
        for m in [re.fullmatch(r"cpu(\d+)", name)]
        if m
    )
    for cpu in cpus:
        root = os.path.join(base, f"cpu{cpu}")
        try:
            online = os.path.join(root, "online")
            if os.path.exists(online) and _read_int(online) != 1:
                continue
        except Exception:
            pass
        try:
            key = ("core", _read_int(os.path.join(root, "topology", "package_id")), _read_int(os.path.join(root, "topology", "core_id")))
        except Exception:
            try:
                with open(os.path.join(root, "topology", "thread_siblings_list")) as f:
                    key = ("siblings", frozenset(_expand_cpu_list(f.read())))
            except Exception as e:
                raise SystemExit(f"cannot derive CPU topology for cpu{cpu} from sysfs ({e})") from e
        groups.setdefault(key, []).append(cpu)
    if not groups:
        raise SystemExit("cannot derive CPU topology from sysfs: no online CPUs found; refusing to guess SMT numbering")
    return sorted(min(v) for v in groups.values())


_MODE_CACHE = {}


def get_mode(mode):
    if mode in _MODE_CACHE:
        return _MODE_CACHE[mode]
    reps = physical_core_reps()
    if mode == "1core":
        if len(reps) < 2:
            raise SystemExit(f"1core mode needs at least 2 physical cores, found {len(reps)} ({reps})")
        server, load = reps[:1], reps[1:]
        workers = "1"
    elif mode == "4core":
        if len(reps) < 8:
            raise SystemExit(
                f"4core mode needs 8 physical cores (4 server + 4 loadgen), found {len(reps)} ({reps}); "
                "refusing to guess SMT numbering"
            )
        server, load = reps[:4], reps[4:8]
        workers = "4"
    else:
        raise SystemExit(f"unknown mode {mode!r}")
    if set(server) & set(load):
        raise SystemExit(f"server and loadgen CPU sets overlap: server={server} load={load}")
    cfg = {
        "server_cpus": ",".join(str(c) for c in server),
        "load_cpus": ",".join(str(c) for c in load),
        "workers": workers,
        "physical_core_reps": reps,
    }
    _MODE_CACHE[mode] = cfg
    return cfg


def modes_table():
    out = {}
    for mode in ("1core", "4core"):
        try:
            cfg = get_mode(mode)
        except SystemExit:
            continue
        out[mode] = {"server_cpus": cfg["server_cpus"], "load_cpus": cfg["load_cpus"], "workers": cfg["workers"]}
    return out


def utc_stamp():
    return datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")


def ensure_writable(path):
    if os.path.exists(path) and os.environ.get("BENCH_OVERWRITE") != "1":
        raise SystemExit(
            f"refusing to overwrite {path}; set BENCH_LABEL to a new label or BENCH_OVERWRITE=1 to replace it deliberately"
        )


def labeled_result_path(kind):
    label = os.environ.get("BENCH_LABEL", "").strip() or utc_stamp()
    return os.path.join(RESULTS, f"{kind}-{label}.json")

PEERS = ["rnx", "go", "rust", "node", "bun", "nginx"]


def artifact(name):
    paths = {
        "rnx": os.path.join(REPO, "tools/web-bench/rnx-server/.rnx-cache/build/release/web-bench-rnx"),
        "go": os.path.join(ROOT, "go-server/server"),
        "rust": os.path.join(ROOT, "rust-server/target/release/web-bench-rust"),
        "node": os.path.join(ROOT, "node-server/server.js"),
        "bun": os.path.join(ROOT, "bun-server/server.js"),
        "nginx": "/usr/bin/nginx",
    }
    return paths[name]


def nginx_conf(port, workers, rundir):
    os.makedirs(rundir, exist_ok=True)
    tpl = os.path.join(ROOT, "nginx/nginx.conf.in")
    with open(tpl) as f:
        text = f.read()
    import getpass

    text = (
        text.replace("__USER__", getpass.getuser())
        .replace("__WORKERS__", workers)
        .replace("__PORT__", str(port))
        .replace("__RUNDIR__", rundir)
    )
    conf = os.path.join(rundir, "nginx.conf")
    with open(conf, "w") as f:
        f.write(text)
    return conf


class Server:
    def __init__(self, name, mode):
        self.name = name
        self.mode = mode
        self.cfg = get_mode(mode)
        self.proc = None
        self.log = None
        self.rundir = os.path.join(RESULTS, "tmp", f"nginx-{mode}-{PORT}")
        self.conf = None

    def start(self):
        env = dict(os.environ)
        env["PORT"] = str(PORT)
        if self.name == "go":
            env["GOMAXPROCS"] = self.cfg["workers"]
        if self.name == "rnx":
            env["WORKERS"] = self.cfg["workers"]
        cpus = self.cfg["server_cpus"]
        if self.name == "rnx":
            cmd = [artifact("rnx")]
        elif self.name == "go":
            cmd = [artifact("go")]
        elif self.name == "rust":
            cmd = [artifact("rust")]
        elif self.name == "node":
            cmd = ["node", artifact("node")]
        elif self.name == "bun":
            cmd = ["bun", artifact("bun")]
        elif self.name == "nginx":
            self.conf = nginx_conf(PORT, self.cfg["workers"], self.rundir)
            cmd = ["nginx", "-c", self.conf, "-g", "daemon off;"]
        else:
            raise ValueError(self.name)
        full = ["taskset", "-c", cpus] + cmd
        logpath = os.path.join(RESULTS, f"server-{self.name}-{self.mode}.log")
        self.log = open(logpath, "ab")
        self.proc = subprocess.Popen(
            full, env=env, stdout=self.log, stderr=subprocess.STDOUT,
            start_new_session=True,
        )
        return self

    def wait_ready(self, timeout=15.0, poll_s=0.002):
        deadline = time.monotonic() + timeout
        last = None
        while time.monotonic() < deadline:
            if self.proc.poll() is not None:
                raise RuntimeError(f"{self.name} exited early rc={self.proc.returncode}")
            try:
                with urllib.request.urlopen(BASE + "/plaintext", timeout=1) as r:
                    body = r.read()
                    if r.status == 200 and body == b"Hello, World!":
                        return True
                    last = (r.status, body)
            except Exception as e:  # noqa: BLE001
                last = e
            time.sleep(poll_s)
        raise RuntimeError(f"{self.name} not ready: {last}")

    def pids(self):
        """Server process plus descendants (nginx workers)."""
        out = []
        seen = set()
        stack = [self.proc.pid]
        while stack:
            pid = stack.pop()
            if pid in seen:
                continue
            seen.add(pid)
            out.append(pid)
            try:
                kids = subprocess.run(
                    ["pgrep", "-P", str(pid)], capture_output=True, text=True, timeout=5
                ).stdout.split()
                stack.extend(int(k) for k in kids)
            except Exception:  # noqa: BLE001
                pass
        return out

    def stop(self):
        try:
            os.killpg(os.getpgid(self.proc.pid), signal.SIGTERM)
        except Exception:  # noqa: BLE001
            pass
        try:
            self.proc.wait(timeout=5)
        except Exception:  # noqa: BLE001
            try:
                os.killpg(os.getpgid(self.proc.pid), signal.SIGKILL)
            except Exception:  # noqa: BLE001
                pass
            self.proc.wait(timeout=5)
        if self.log:
            self.log.close()


def read_smaps_rollup(pid):
    pss_kib = rss_kib = 0
    with open(f"/proc/{pid}/smaps_rollup") as f:
        for line in f:
            if line.startswith("Pss:"):
                pss_kib = int(line.split()[1])
            elif line.startswith("Rss:"):
                rss_kib = int(line.split()[1])
    return pss_kib, rss_kib


def mem_snapshot(server):
    pss = rss = 0
    for pid in server.pids():
        try:
            p, r = read_smaps_rollup(pid)
            pss += p
            rss += r
        except FileNotFoundError:
            pass
    return {"pss_kib": pss, "rss_kib": rss, "pids": server.pids()}


def cpu_times(server):
    total = 0.0
    for pid in server.pids():
        try:
            with open(f"/proc/{pid}/stat") as f:
                fields = f.read().rsplit(")", 1)[1].split()
            # utime+stime in clock ticks (fields 14,15 overall; after comm
            # split they are at index 11,12).
            ticks = int(fields[11]) + int(fields[12])
            total += ticks / os.sysconf("SC_CLK_TCK")
        except Exception:  # noqa: BLE001
            pass
    return total


def _children_cpu_s():
    usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    return usage.ru_utime + usage.ru_stime


LOADGEN_SATURATION_PCT = 85.0


def run_oha(server, mode, endpoint, conc, duration_s, tag):
    load_cpus = get_mode(mode)["load_cpus"]
    n_load_cpus = len(parse_cpu_set(load_cpus))
    if parse_cpu_set(load_cpus) & parse_cpu_set(get_mode(mode)["server_cpus"]):
        raise SystemExit(f"server and loadgen CPU sets overlap for mode {mode}")
    url = BASE + endpoint
    out_json = os.path.join(RESULTS, f"oha-{tag}.json")
    # oha flags: -z duration, -c concurrency; keepalive is on by default.
    cmd = [
        "taskset", "-c", load_cpus,
        "oha", "-z", f"{duration_s}s", "-c", str(conc), "-w",
        "--no-tui", "--output-format", "json",
        url,
    ]
    t0 = time.monotonic()
    cpu0 = cpu_times(server)
    # Snapshot RUSAGE_CHILDREN immediately before and after oha. cpu_times
    # spawns pgrep helpers, so either snapshot taken across it would mix
    # helper CPU into the loadgen figure.
    child0 = _children_cpu_s()
    proc = subprocess.run(cmd, capture_output=True, text=True, timeout=duration_s + 60)
    child1 = _children_cpu_s()
    wall = time.monotonic() - t0
    cpu1 = cpu_times(server)
    loadgen_cpu_s = child1 - child0
    loadgen_cores = loadgen_cpu_s / wall if wall > 0 else 0.0
    loadgen_util_pct = 100.0 * loadgen_cpu_s / (wall * n_load_cpus) if wall > 0 and n_load_cpus else 0.0
    loadgen_saturated = loadgen_util_pct >= LOADGEN_SATURATION_PCT
    if loadgen_saturated:
        print(
            f"WARNING {tag}: oha used {loadgen_cpu_s:.2f}s CPU over {wall:.2f}s wall "
            f"({loadgen_util_pct:.1f}% of {n_load_cpus} pinned loadgen CPUs); "
            "throughput may be client-capped, not server-limited",
            flush=True,
        )
    if proc.returncode != 0:
        raise RuntimeError(f"oha failed {tag}: {proc.stderr[-2000:]}")
    data = json.loads(proc.stdout)
    with open(out_json, "w") as f:
        json.dump(data, f, indent=1)
    summary = data.get("summary", {})
    lat_s = data.get("latencyPercentiles", {})
    lat_ms = data.get("metrics", {}).get("latency_ms", {})
    status_dist = data.get("statusCodeDistribution", {})
    n_req = sum(status_dist.values()) if status_dist else 0
    # CPU seconds consumed by the server process tree during the run.
    cpu_s = cpu1 - cpu0
    return {
        "server": server.name,
        "mode": mode,
        "endpoint": endpoint,
        "concurrency": conc,
        "duration_s": duration_s,
        "wall_s": round(wall, 3),
        "rps": summary.get("requestsPerSec"),
        "requests": n_req,
        "status_dist": status_dist,
        "errors": data.get("errorDistribution"),
        "p50_ms": lat_ms.get("p50", (lat_s.get("p50") or 0) * 1000),
        "p75_ms": (lat_s.get("p75") or 0) * 1000,
        "p90_ms": (lat_s.get("p90") or 0) * 1000,
        "p95_ms": lat_ms.get("p95", (lat_s.get("p95") or 0) * 1000),
        "p99_ms": lat_ms.get("p99", (lat_s.get("p99") or 0) * 1000),
        "p999_ms": (lat_s.get("p99.9") or 0) * 1000,
        "avg_ms": lat_ms.get("mean", (summary.get("average") or 0) * 1000),
        "max_ms": lat_ms.get("max", (summary.get("slowest") or 0) * 1000),
        "server_cpu_s": round(cpu_s, 3),
        "server_cpu_per_req_us": round(cpu_s / max(1, n_req) * 1e6, 2),
        "loadgen_cpu_s": round(loadgen_cpu_s, 3),
        "loadgen_cores_used": round(loadgen_cores, 3),
        "loadgen_util_pct": round(loadgen_util_pct, 1),
        "loadgen_cpus": load_cpus,
        "loadgen_saturated": loadgen_saturated,
        "tag": tag,
    }


def bench_matrix(peers, modes, endpoints, concs, trials, duration_s, label):
    os.makedirs(RESULTS, exist_ok=True)
    ensure_writable(os.path.join(RESULTS, f"bench-{label}.json"))
    rows = []
    for name in peers:
        for mode in modes:
            srv = Server(name, mode).start()
            try:
                srv.wait_ready()
                # Warmup: 2s at c=8 on plaintext, not recorded.
                run_oha(srv, mode, "/plaintext", 8, 2, f"{label}-warmup-{name}-{mode}")
                for endpoint in endpoints:
                    for conc in concs:
                        for trial in range(trials):
                            tag = f"{label}-{name}-{mode}-{endpoint.strip('/')}-c{conc}-t{trial}"
                            row = run_oha(srv, mode, endpoint, conc, duration_s, tag)
                            row["trial"] = trial
                            rows.append(row)
                            print(
                                f"{tag}: rps={row['rps']:.0f} p50={row['p50_ms']:.3f}ms "
                                f"p99={row['p99_ms']:.3f}ms cpu/req={row['server_cpu_per_req_us']:.1f}us "
                                f"loadgen={row['loadgen_util_pct']:.1f}%",
                                flush=True,
                            )
                snap = mem_snapshot(srv)
                print(f"{name} {mode} post-load mem: {snap}", flush=True)
                rows.append({"server": name, "mode": mode, "post_load_mem": snap})
            finally:
                srv.stop()
    out = os.path.join(RESULTS, f"bench-{label}.json")
    with open(out, "w") as f:
        json.dump(rows, f, indent=1)
    print("wrote", out)
    return rows


def _verify_sockets_alive(socks):
    alive = 0
    for s in socks:
        prev_timeout = s.gettimeout()
        try:
            s.settimeout(0.0)
            try:
                data = s.recv(1, socket.MSG_PEEK | socket.MSG_DONTWAIT)
            except BlockingIOError:
                alive += 1
                continue
            except OSError:
                data = b""
        finally:
            s.settimeout(prev_timeout)
        if data == b"":
            raise RuntimeError("idle-memory check: a held connection was closed by the server; refusing to publish a diluted per-connection figure")
        alive += 1
    return alive


def idle_conn_memory(peers, mode="1core"):
    resource.setrlimit(resource.RLIMIT_NOFILE, (65536, 65536))
    results = {}
    for name in peers:
        srv = Server(name, mode).start()
        socks = []
        try:
            srv.wait_ready()
            time.sleep(0.5)
            base = mem_snapshot(srv)
            levels = {}
            target = 0
            for level in (100, 1000, 5000):
                while target < level:
                    s = socket.create_connection(("127.0.0.1", PORT), timeout=10)
                    s.sendall(
                        b"GET /plaintext HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"
                    )
                    # Read one response (headers + 13-byte body).
                    buf = b""
                    while b"\r\n\r\n" not in buf:
                        chunk = s.recv(4096)
                        if not chunk:
                            break
                        buf += chunk
                    head, _, rest = buf.partition(b"\r\n\r\n")
                    clen = 13
                    for line in head.split(b"\r\n"):
                        if line.lower().startswith(b"content-length:"):
                            clen = int(line.split(b":", 1)[1].strip())
                    while len(rest) < clen:
                        rest += s.recv(4096)
                    socks.append(s)
                    target += 1
                time.sleep(0.5)
                alive = _verify_sockets_alive(socks)
                snap = mem_snapshot(srv)
                levels[str(level)] = {
                    "pss_kib": snap["pss_kib"],
                    "rss_kib": snap["rss_kib"],
                    "delta_pss_kib_vs_base": snap["pss_kib"] - base["pss_kib"],
                    "per_conn_pss_kib": (snap["pss_kib"] - base["pss_kib"]) / level,
                    "sockets_verified_alive": alive,
                }
                print(f"{name} idle {level}: {levels[str(level)]}", flush=True)
            results[name] = {"mode": mode, "baseline": base, "levels": levels}
        finally:
            for s in socks:
                try:
                    s.close()
                except Exception:  # noqa: BLE001
                    pass
            srv.stop()
            time.sleep(0.5)
    out = labeled_result_path("idle-memory")
    ensure_writable(out)
    with open(out, "w") as f:
        json.dump(results, f, indent=1)
    print("wrote", out)
    return results


COLDSTART_POLL_S = 0.0002


def cold_start(peers, launches=7):
    load_cpus = get_mode("1core")["load_cpus"]
    poller_cpu = sorted(parse_cpu_set(load_cpus))[0]
    orig_affinity = None
    poller_pinned = False
    try:
        orig_affinity = os.sched_getaffinity(0)
        os.sched_setaffinity(0, {poller_cpu})
        poller_pinned = True
    except Exception:  # noqa: BLE001
        poller_pinned = False
    results = {}
    try:
        for name in peers:
            times = []
            for _ in range(launches):
                srv = Server(name, "1core")
                t0 = time.monotonic()
                srv.start()
                try:
                    srv.wait_ready(timeout=15, poll_s=COLDSTART_POLL_S)
                    times.append((time.monotonic() - t0) * 1000)
                finally:
                    srv.stop()
                    time.sleep(0.2)
            results[name] = {
                "launches_ms": [round(t, 2) for t in times],
                "median_ms": round(statistics.median(times), 2),
                "min_ms": round(min(times), 2),
                "max_ms": round(max(times), 2),
                "spread_ms": round(max(times) - min(times), 2),
                "poll_interval_ms": round(COLDSTART_POLL_S * 1000, 2),
                "poller_cpu": poller_cpu if poller_pinned else None,
                "poller_pinned": poller_pinned,
                "resolution_note": "Polled every 0.2 ms plus one HTTP connect; do not rank medians differing by less than 2 ms",
            }
            print(f"{name} cold start median {results[name]['median_ms']} ms {results[name]['launches_ms']}", flush=True)
    finally:
        if poller_pinned and orig_affinity is not None:
            try:
                os.sched_setaffinity(0, orig_affinity)
            except Exception:  # noqa: BLE001
                pass
    out = labeled_result_path("cold-start")
    ensure_writable(out)
    with open(out, "w") as f:
        json.dump(results, f, indent=1)
    print("wrote", out)
    return results


def sizes():
    out = {}
    for name in PEERS:
        p = artifact(name)
        if name in ("node", "bun"):
            out[name] = {"artifact": p, "bytes": os.path.getsize(p), "note": "script"}
        else:
            out[name] = {"artifact": p, "bytes": os.path.getsize(p)}
    print(json.dumps(out, indent=1))
    return out


def load_peer_baseline():
    path = os.path.join(ROOT, "peer-baseline.json")
    with open(path) as f:
        return json.load(f)


def write_combined(label, rows):
    baseline = load_peer_baseline()
    peer_medians = {}
    for name, entry in baseline["peers"].items():
        peer_medians[name] = {
            "matrix": {
                mode: {
                    ep: {
                        conc: {
                            k: v
                            for k, v in (cell or {}).items()
                            if k.endswith(("_median", "_min", "_max")) or k == "trials"
                        }
                        for conc, cell in cells.items()
                    }
                    for ep, cells in modes.items()
                }
                for mode, modes in entry["matrix"].items()
            },
            "idle_memory_1core": entry.get("idle_memory_1core"),
            "cold_start": entry.get("cold_start"),
            "post_load_mem": entry.get("post_load_mem"),
            "binary_bytes": baseline.get("binary_bytes", {}).get(name),
        }
    combined = {
        "label": label,
        "peers_mode": "saved",
        "peer_baseline_file": "peer-baseline.json",
        "peer_baseline_generated_from": baseline.get("generated_from"),
        "peer_baseline_methodology": baseline.get("methodology"),
        "peer_baseline_versions": baseline.get("versions"),
        "rnx_rows": rows,
        "peer_medians": peer_medians,
    }
    out = os.path.join(RESULTS, f"bench-{label}-combined.json")
    ensure_writable(out)
    with open(out, "w") as f:
        json.dump(combined, f, indent=1)
    print("wrote", out)
    return out


def _peer_configs():
    return {
        "go": "tools/web-bench/go-server/main.go, GOMAXPROCS=workers per mode, IdleTimeout 120s",
        "rust": "tools/web-bench/rust-server (axum, tokio multi_thread), release profile",
        "node": "tools/web-bench/node-server/server.js, node (default heap; former --max-old-space-size=512 flag removed after CRIT-0442), keepAliveTimeout 120000",
        "bun": "tools/web-bench/bun-server/server.js, Bun.serve idleTimeout 120",
        "nginx": "tools/web-bench/nginx/nginx.conf.in, worker_processes per mode, worker_connections 65536, access_log off, sendfile on",
    }


def _machine_info():
    cpu = None
    try:
        with open("/proc/cpuinfo") as f:
            for line in f:
                if line.startswith("model name"):
                    cpu = line.split(":", 1)[1].strip()
                    break
    except OSError:
        pass
    return {
        "host": platform.node(),
        "os": platform.platform(),
        "cpu": cpu,
        "logical_cpus": os.cpu_count(),
    }


AGGREGATE_FIELDS = [
    "rps",
    "p50_ms",
    "p75_ms",
    "p90_ms",
    "p95_ms",
    "p99_ms",
    "p999_ms",
    "avg_ms",
    "max_ms",
    "server_cpu_per_req_us",
    "server_cpu_s",
    "loadgen_cpu_s",
    "loadgen_cores_used",
    "loadgen_util_pct",
    "requests",
]


def _rel(path):
    return os.path.relpath(path, ROOT)


def _pick_existing(candidates):
    for path in candidates:
        if path and os.path.exists(path):
            return path
    return None


def aggregate(label, output=None, idle_file=None, cold_file=None):
    if not label or not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]*", label):
        raise SystemExit(f"aggregate needs a plain label (no paths), got {label!r}")
    plain_path = os.path.join(RESULTS, f"bench-{label}.json")
    json_path = os.path.join(RESULTS, f"bench-{label}-json.json")
    for path in (plain_path, json_path):
        if not os.path.exists(path):
            raise SystemExit(f"aggregate: missing matrix file {path}")
    idle_path = _pick_existing([
        idle_file,
        os.path.join(RESULTS, f"idle-memory-{label}.json"),
        os.path.join(RESULTS, "idle-memory.json"),
    ])
    cold_path = _pick_existing([
        cold_file,
        os.path.join(RESULTS, f"cold-start-{label}.json"),
        os.path.join(RESULTS, "cold-start.json"),
    ])
    idle = {}
    if idle_path:
        with open(idle_path) as f:
            idle = json.load(f)
    cold = {}
    if cold_path:
        with open(cold_path) as f:
            cold = json.load(f)

    grouped = {}
    post_load = {}
    durations = set()
    for path, hint in ((plain_path, "/plaintext"), (json_path, "/json")):
        with open(path) as f:
            rows = json.load(f)
        for row in rows:
            server = row.get("server")
            if not server or server == "rnx":
                continue
            mode = row.get("mode")
            if "post_load_mem" in row:
                post_load.setdefault(server, {})[f"{mode}-{hint.strip('/')}"] = row["post_load_mem"]
                continue
            endpoint = row.get("endpoint")
            conc = row.get("concurrency")
            grouped.setdefault(server, {}).setdefault(mode, {}).setdefault(endpoint, {}).setdefault(conc, []).append(row)
            if row.get("duration_s") is not None:
                durations.add(row["duration_s"])
    if not grouped:
        raise SystemExit(f"aggregate: no peer rows in {plain_path} / {json_path} (rnx-only label?)")

    peers_out = {}
    for server in PEERS:
        if server == "rnx" or server not in grouped:
            continue
        matrix = {}
        for mode in sorted(grouped[server]):
            matrix[mode] = {}
            for endpoint in sorted(grouped[server][mode]):
                matrix[mode][endpoint] = {}
                for conc in sorted(grouped[server][mode][endpoint]):
                    trials = grouped[server][mode][endpoint][conc]
                    cell = {"trials": len(trials)}
                    for field in AGGREGATE_FIELDS:
                        vals = [r[field] for r in trials if r.get(field) is not None]
                        if not vals:
                            continue
                        cell[f"{field}_median"] = statistics.median(vals)
                        cell[f"{field}_min"] = min(vals)
                        cell[f"{field}_max"] = max(vals)
                    status = {}
                    errors = {}
                    for r in trials:
                        for k, v in (r.get("status_dist") or {}).items():
                            status[k] = status.get(k, 0) + v
                        err = r.get("errors")
                        if isinstance(err, dict):
                            for k, v in err.items():
                                errors[k] = errors.get(k, 0) + v
                    cell["status_dist"] = status
                    cell["errors"] = errors
                    matrix[mode][endpoint][f"c{conc}"] = cell
        entry = {"matrix": matrix}
        if server in idle:
            entry["idle_memory_1core"] = idle[server]
        if server in cold:
            entry["cold_start"] = cold[server]
        if server in post_load:
            entry["post_load_mem"] = post_load[server]
        peers_out[server] = entry

    existing = {}
    existing_path = os.path.join(ROOT, "peer-baseline.json")
    if os.path.exists(existing_path):
        try:
            with open(existing_path) as f:
                existing = json.load(f)
        except Exception:  # noqa: BLE001
            existing = {}

    binary_bytes = {}
    if existing.get("binary_bytes"):
        binary_bytes = existing["binary_bytes"]
    else:
        for name in peers_out:
            try:
                p = artifact(name)
                entry = {"artifact": p, "bytes": os.path.getsize(p)}
                if name in ("node", "bun"):
                    entry["note"] = "script"
                binary_bytes[name] = entry
            except Exception:  # noqa: BLE001
                continue

    baseline = {
        "format": "web-bench peer baseline v1",
        "generated_from": {
            "matrix_files": [_rel(plain_path), _rel(json_path)],
            "idle_memory_file": _rel(idle_path) if idle_path else None,
            "cold_start_file": _rel(cold_path) if cold_path else None,
            "pass": label,
            "generated_by": f"bench.py aggregate {label}",
            "note": "Peer medians over 3 trials of 5s after a 2s warmup at c8. Regenerate only on deliberate revalidation: rebuild peers, run bench.py full --peers=run with a new BENCH_LABEL, run memory and coldstart with the same label, then run bench.py aggregate <label>.",
        },
        "provenance_notes": existing.get("provenance_notes") or [
            "Curated one-time reference baseline, tracked in git on purpose while raw results/ stay gitignored; see README (Peer baseline).",
            "Rebuild with bench.py aggregate <label> from labeled raw results on the machine that ran them.",
        ],
        "methodology": {
            "harness": "tools/web-bench/bench.py (oha load generator)",
            "pinning": modes_table(),
            "port": PORT,
            "endpoints": {
                "/plaintext": "HTTP 200 text/plain \"Hello, World!\" (13 bytes, Content-Length set)",
                "/json": "HTTP 200 application/json {\"message\":\"Hello, World!\"} (27 bytes, Content-Length set)",
            },
            "concurrency": {"plaintext": [1, 8, 64, 256], "json": [64]},
            "trials": 3,
            "duration_s": sorted(durations)[0] if durations else 5,
            "warmup": "2s at c8 on /plaintext, not recorded",
            "keepalive": "on (oha default); server keep-alive timeout 120s",
        },
        "machine": existing.get("machine") or _machine_info(),
        "versions": existing.get("versions") or {},
        "peer_configs": existing.get("peer_configs") or _peer_configs(),
        "binary_bytes": binary_bytes,
        "peers": peers_out,
    }
    out = output or existing_path
    os.makedirs(os.path.dirname(os.path.abspath(out)), exist_ok=True)
    with open(out, "w") as f:
        json.dump(baseline, f, indent=1)
        f.write("\n")
    print("wrote", out)
    return baseline


if __name__ == "__main__":
    _opt_prefixes = ("--peers=", "--output=", "--idle=", "--cold=")
    args = [a for a in sys.argv[1:] if not a.startswith(_opt_prefixes)]
    peers_mode = "run"
    opts = {}
    for a in sys.argv[1:]:
        if a.startswith("--peers="):
            peers_mode = a.split("=", 1)[1]
        elif a.startswith(("--output=", "--idle=", "--cold=")):
            k, v = a[2:].split("=", 1)
            opts[k] = v
    if peers_mode not in ("run", "saved", "none"):
        raise SystemExit(f"unknown --peers mode {peers_mode!r} (want run|saved|none)")
    run_peers = PEERS if peers_mode == "run" else ["rnx"]
    label = os.environ.get("BENCH_LABEL", "full")
    what = args[0] if args else "screen"
    if what in ("-h", "--help", "help"):
        print(__doc__)
    elif what == "aggregate":
        agg_label = args[1] if len(args) > 1 else os.environ.get("BENCH_LABEL", "")
        if not agg_label:
            raise SystemExit("usage: bench.py aggregate <label> [--output=PATH] [--idle=FILE] [--cold=FILE]")
        aggregate(agg_label, output=opts.get("output"), idle_file=opts.get("idle"), cold_file=opts.get("cold"))
    elif what == "screen":
        screen_label = os.environ.get("BENCH_LABEL", "").strip() or f"screen-{utc_stamp()}"
        bench_matrix(run_peers, ["1core"], ["/plaintext"], [64], 3, 3, screen_label)
    elif what == "full":
        ensure_writable(os.path.join(RESULTS, f"bench-{label}.json"))
        ensure_writable(os.path.join(RESULTS, f"bench-{label}-json.json"))
        if peers_mode == "saved":
            ensure_writable(os.path.join(RESULTS, f"bench-{label}-combined.json"))
        rows = bench_matrix(
            run_peers,
            ["1core", "4core"],
            ["/plaintext"],
            [1, 8, 64, 256],
            3,
            5,
            label,
        )
        # JSON endpoint subset at c=64, both modes.
        rows += bench_matrix(
            run_peers,
            ["1core", "4core"],
            ["/json"],
            [64],
            3,
            5,
            label + "-json",
        )
        if peers_mode == "saved":
            write_combined(label, rows)
    elif what == "memory":
        idle_conn_memory(run_peers, mode=os.environ.get("BENCH_MODE", "1core"))
    elif what == "coldstart":
        cold_start(run_peers)
    elif what == "sizes":
        if peers_mode == "run":
            sizes()
        else:
            print(json.dumps({"rnx": {"artifact": artifact("rnx"), "bytes": os.path.getsize(artifact("rnx"))}},
                             indent=1))
    else:
        raise SystemExit(f"unknown command {what}")

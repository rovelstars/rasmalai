---
title: "Distributed Builds"
description: "Opt-in LAN build nodes with rnx node and rnx build --mesh, RAM-first caching, discovery, current limits, and planned test sharding."
section: "Toolchain and Diagnostics"
icon: "Globe"
---

# Distributed Builds

`rnx` can offload missing cached build products to trusted build nodes on your LAN. The feature has two commands: `rnx node` runs a worker daemon on a peer machine, and `rnx build --mesh` asks reachable nodes to build missing products before the normal local build runs.

Mesh is opt-in and narrow in scope. It distributes only missing cached products, and if your local cache is already warm, it does no work at all.

## Quick start

Start a worker daemon on a trusted machine on your network:

```sh
rnx node
```

With no flags, `rnx node` binds an ephemeral TCP port (the OS chooses the port and the daemon prints it to stderr) and broadcasts discovery beacons over UDP port `49711` about every `700 ms`.

From another machine, inspect reachable nodes:

```sh
rnx node --probe
rnx node --probe --json
```

`rnx node --probe` listens for beacons for `--timeout-ms` (default `1500`) and prints a table of discovered nodes to stdout with a summary line on stderr.

To opt in during a build, pass `--mesh` (or set `RNX_MESH=1`):

```sh
rnx build --mesh
rnx build --mesh --mesh-peer 192.168.1.40:49711
RNX_MESH=1 rnx build
```

`--mesh-peer <ip:port>` adds a directed discovery target and can be repeated. Discovery is non-blocking with respect to build correctness: the coordinator waits up to `3500 ms` for nodes, and if no node answers, the build prints `mesh: no nodes found, building locally` to stderr and proceeds locally.

## How it works

### What gets distributed

The coordinator compares the pinned products required by the build against what is already in your local product cache. Only **missing products** are queued for remote execution.

- When the local cache is warm (products were already built locally, fetched from a node, or seeded from a release), the candidate list is empty and mesh does no work.
- Pinned missing `@std/*` products come first, followed by missing locally resolved non-`@std` dependencies.
- Project packages, workspace compilation, Rust bridge builds, and Cargo builds are not distributed. They build locally.

### Parallel dispatch (P1)

Current mesh builds support concurrent product dispatch (`MAX_IN_FLIGHT_CANDIDATES = 4`), sending independent missing products to reachable nodes over TLS while respecting dependency ordering and deduplicating identical in-flight products.

Each coordinator still checks the target and toolchain digest before sending work. A node with a mismatched digest for the requested target is skipped. Returned products are verified and written into the same product cache layout a local precompile uses.

### Scheduling and fallback

The coordinator estimates local and remote completion times using historical run data (`.rnx-cache/mesh-stats.json`), measured network bandwidth, and chunks a node already holds. Two gates keep small builds fast:

- Actions estimated under `300 ms` locally (`SKIP_BELOW_LOCAL_MS = 300`) stay local.
- Remote dispatch runs only when estimated transfer plus remote build time beats `0.8` (`DISPATCH_RATIO = 0.8`) times the local estimate.

A node that fails three times is evicted for the rest of the build with a warning naming the node. Any mesh failure (no nodes found, refused token, timeout, or worker error) falls back cleanly to a local build. Mesh cannot fail your build.

### Storage: RAM by default

Chunks transferred to and produced by `rnx node` live in a content-addressed store (CAS):

- `--storage ram` is the default. Chunks stay in memory up to `25%` of free RAM at startup (minimum `64 MiB`, maximum `4 GiB`; override with `--ram-limit-mb`) and are discarded when the daemon exits.
- `--storage disk` writes chunks under `--storage-dir` (default `~/.cache/rnx/mesh-cas`) so they survive daemon restarts. `--idle-ttl <secs>` (default `600`) sweeps untouched disk chunks.

### Discovery and ports

- TCP listener: `--listen <addr>` defaults to `0.0.0.0:0`, picking an ephemeral port at startup.
- UDP discovery: broadcasts on port `49711` about every `700 ms` (with jitter). Use `--discovery-addr <host:port>` for a single directed endpoint (for example, same-host testing or container networks).

### Security and trust boundary

Connections use TLS by default. Each `rnx node` generates a self-signed certificate for `localhost` and `127.0.0.1` at startup, and the coordinator pins the certificate fingerprint advertised in the beacon. Set `--insecure` on the node (or `RNX_MESH_INSECURE=1` on the coordinator) only on networks where plaintext TCP is acceptable.

Pass `--token <secret>` (or set `RNX_MESH_TOKEN`) on the node and set `RNX_MESH_TOKEN` on the coordinator so nodes reject clients with a missing or mismatched token.

Shared token and TLS provide LAN authentication, not execution sandboxing. A node executes accepted build actions with the operator's user privileges. Run `rnx node` only on trusted machines and networks.

## Current limits

- **Warm cache does no work.** Once products are in the local cache, later builds hit the cache and send nothing to nodes.
- **No Rust workspace or CGU distribution.** Mesh does not distribute `cargo` workspace builds, Rust bridge builds, or per-CGU project compilation.
- **Test sharding not exposed yet.** The shard frames and coordinator dispatch have landed (P2b), but `rnx test` has no shard flag yet, so `rnx test` runs locally today. Distributed `rnx test` is planned (see below).
- **One active build per peer.** While the coordinator can keep up to `4` independent candidates in flight across peers (`MAX_IN_FLIGHT_CANDIDATES = 4`), `mesh_coord.rs` currently serializes one active build per peer (`active` set), and build products sort eligible nodes by `slots_free` rather than `ram_free_mb`.
- **Single-buffer framing.** `read_frame` currently buffers up to `MAX_FRAME_BYTES = 256 MiB` in a single allocation rather than streaming 1 MiB chunks.
- **Per-node, non-shared cache.** In RAM mode, chunks vanish on daemon restart. Even in disk mode, nodes do not share a peer-to-peer CAS outside what a coordinator transfers during a build.
- **No `rnx mesh` introspection subcommand yet.** `rnx mesh status|workers|tx` is planned (see [Toolchain CLI](/manual/25-toolchain-cli)); use `rnx node --probe` and `--verbose` on `rnx build --mesh` today.
- **Best-effort cancellation.** A `Cancel` frame drops late results when possible, but an action already running inside a worker is not interrupted mid-build.

<!-- rnx-example: fragment test fn shape; mesh distributes dependency products, not test bodies, until a shard flag reaches rnx test -->
```rnx
test fn addsUp() {
    assert(1 + 1 == 2, "math");
}
```

## Planned: test-shard jobs and broader distribution

The distributed build plan covers two distinct job classes: building content-addressed dependency products (active today for the scope above) and running identified test shards of a workspace snapshot (planned).

Planned work includes:

- **Test-shard jobs (planned).** The coordinator already carries `TestJob` shard frames with a frozen membership digest and verifies exact membership before dispatch. The workspace gate plan uses nextest `--partition hash:i/N` shards plus capability-pinned lanes, and merges results by test identity with no automatic retry of test failures. A source revision and toolchain fingerprint are frozen before dispatch.
- **Footprint-aware scheduling (planned).** Using `ram_free_mb` and per-action RAM estimates to route build jobs safely across mixed-RAM fleets, with streamed 1 MiB transport and cache-affinity scoring. The CAS already chunks storage at 1 MiB; the frame transport still allocates one buffer. Test-shard footprint estimation has landed (P2b).
- **Shared peer CAS and general actions (planned).** Extending distributed actions beyond dependency products to per-CGU compilation and shared peer-to-peer caching.

None of the planned items above are active in `rnx build --mesh` today, and `rnx test` still runs locally.

## When mesh helps and when it does nothing

Mesh helps when:

- You bring up a fresh developer machine or CI runner with an empty product cache and another trusted LAN node already has the toolchain and spare capacity.
- A toolchain update invalidates cached products and you have a cold batch of independent missing products to build across multiple peers.

Mesh does nothing when:

- Your local cache is already warm. With zero missing products, no network jobs are dispatched.
- The missing action is estimated below `300 ms` locally, or transfer plus remote build time is not faster than `0.8x` the local estimate.
- You are editing your own project code, compiling a Rust workspace with Cargo, or building a Rust bridge.
- You are running `rnx test` (no shard flag yet; distributed test sharding is planned, not implemented).
- No reachable node matches the target toolchain digest (the build falls back locally).

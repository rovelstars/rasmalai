# cache

Selfhost port of the Rust frontend cache, deplock, product-store,
stdlib-seed, bridge-epoch, cargo-GC, and lease modules
(`compiler/frontend/src/cache.rs`, `depcache.rs`, `deplock.rs`,
`products.rs`, `stdlib_seed.rs`, `bridge_epoch.rs`, `cache_gc.rs`,
`lease.rs`, plus the `atomic_write`/`lock_file` helpers and the CAS
blob pair that lives in the Rust `fetch` store).

## What is ported

- Lowered-module cache keys: `toolchainParts` emits the same eight
  length-prefixed parts in the same order as Rust, including
  `LOWERED_MODULE_CACHE_LOGIC_VERSION`, and `fingerprintHex` frames
  every part with a u64 length prefix. Keys for the corpus (stdlib
  packages, selfhost packages, and the full-tree stdlib digest)
  match the Rust oracle byte-for-byte; see Equivalence below.
- Policy and indexes: `CachePolicy` budgets/watermarks/pool shares,
  the activity TSV index with its 15-minute throttle, the
  `status.json` usage snapshot (Rust field order, byte-sorted
  buckets), the project registry TSV, orphan pruning, bounded LRU
  pruning, and opportunistic auto-GC behind a flock.
- CAS chunk store: `casPut`/`casGet` with sha256 integrity checks,
  the two-character fanout layout under `store/cas/`, and the 1 MiB
  chunk limit from the Rust fetch store.
- Dep products: the `RNXDEP01` binary framing (version 2,
  sorted files and edges), path rebasing, content and dep-set
  digests, and the global product pool with its 9-line manifest
  plus the ELF-checked global object pool and LRU pruning.
- Deplock: `Project.deplock` parse/render/load/write is
  byte-identical, including the rust-graph block, sysroot pins,
  grants canonicalization (host/port lowercasing), and the
  `grantsHash` framing. `@std` pin precedence is committed deplock,
  then project pin, then global pin, then the fallback version.
- Stdlib seed: the 22 seed tops, requirements at `*`, pin
  read/write, pin merging into the deplock, missing-pin recording,
  and checkout staging (`stageStdCheckoutPackage` /
  `stageStdCheckoutTree`, including the `net/http` single-package
  form and the per-top stage permissions for env/fs/io/process).
- Bridge epochs and cargo GC: prune-state records, epoch rotation
  under both lock files, dead-epoch planning, cargo profile GC
  planning (keep-newest per group plus grace, whole-hash-dir
  removal through `.trash`), trash sweeping, and lease files with
  flock-held guards.

## Equivalence evidence

`tools/equivalence.rnx` prints the same key material as a small
Rust oracle binary built against the frontend crate. Corpus used:
`compiler/stdlib/src/fs`, `compiler/selfhost/checksum`,
`compiler/selfhost/cache`, plus the full stdlib digest and the
real `compiler/stdlib/src/Project.deplock`.

- Fingerprints and toolchain parts, stdlib digest, and per-file
  src-tree digests: identical.
- Deplock round-trip of the real stdlib lockfile (33 packages plus
  the rust graph): byte-identical for both implementations.
- Dep-product encoding of a two-file/two-edge sample: identical.
- Package checksums (selfhost checksum port): identical.
- Grants hash: identical.

Perf (median of 3, this machine): the Rust oracle binary computes
the full key set in about 0.014 s; `rnx run` on the equivalence
tool takes about 1.43 s, dominated by JIT startup rather than the
hashing itself. The numbers are not directly comparable: one is a
prebuilt binary, the other compiles and runs in one process.

## Deliberate differences

- Mtime granularity. Rust caches file digests under
  (path, size, mtime-with-nanos) memo keys and its stdlib digest
  memo key uses nanosecond mtimes. `@std/fs` FileStat exposes
  whole-second mtimes only, so this port drops both memos and
  re-reads. Digest bytes are unchanged for unchanged trees. A
  same-size edit inside one second changes the key here; the Rust
  memo could still serve the old entry until the mtime ticked.
  Products stay correct either way because the digest always
  covers the bytes actually read. `srcTreeRapidSameSizeEditChangesDigest`
  pins this behavior.
- Hardlink dedup. Rust usage/GC scans count a hardlinked file once
  per (device, inode) on Unix. The `@std/fs` stat surface exposes
  no inode, so scans here count once per path. A tree whose files
  are hardlinked internally over-reports bytes in this port.
- Resolve scope. `resolvePathLock` collects path dependencies
  recursively and rolls up declared permissions. Path packages
  without declared permissions record empty requires here instead
  of the source-analyzed capabilities the Rust resolver computes.
  Registry, git, url, and native resolution fail closed with a
  named error until the fetch port lands.
- Protected-path writes. Under the `rnx test` sandbox, writes to
  `Project.config`/`Project.deplock` go through a shell heredoc
  (the pack-test precedent) because the sandbox rejects direct
  writes to protected names. Outside the sandbox the atomic
  rename path is used.
- No compression anywhere in these modules: products are stored
  uncompressed, matching Rust. The gzip codec used by the Rust
  registry transport is part of the deferred fetch port.

## Deferred (Phase 6c)

- `fetch.rs` / `oci.rs` transport: registry resolution, chunk
  download, store index, git deps, and the generation server used
  by network seeding. `seedStdlibCache` is not ported; checkout
  staging is.
- `bindgen.rs`.
- Rust-graph resolution from Cargo (parse/render above is complete;
  producing the graph is not).
- Capability analysis of undeclared path dependencies, native
  pin/system-library verification, and lease registry sharing
  across processes (the in-process registry here is per-process).

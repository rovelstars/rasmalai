# fetch

Selfhost port of the Rust frontend registry, git, store, and OCI
resolution logic (`compiler/frontend/src/fetch.rs`, `oci.rs`, and
`gzip.rs`), built on the sibling `modules`, `cache`, `checksum`,
`tar`, and `diagnostics` packages. This tree is compiler-internal
code.

## Layout

- `fetch.rnx`: registry base expansion and auth selection, semver
  ranges (`engineSatisfied` with the Rust prerelease rules), local
  vendor overrides (`localOverrideDir`/`resolveLocalOverride`),
  alias chains (`resolveAliasSpec`, with the locked-version
  fallback read through the cache deplock parser), the store and
  project-cache inventories (`storeHaveUnder`, `scanHaveUnder`,
  `findStorePkgUnder`), and the offline cached-selection judgement
  (`judgeCached`, `probeCache`, `offlineCacheMiss`).
- `gitdep.rnx`: git subprocess fetching through `@std/process`
  (shallow clone with full-clone fallback, the `.rnx-fetch`
  marker cache, `resolveGitDep`, `fetchAllGitDeps`, vendor copies).
  Git runs as `git -C <dir> ...` argument form: `SpawnOptions`
  with a cwd panics in the stage-0 test sandbox.
- `registry.rnx`: the registry wire protocol (discovery, resolve
  request/response JSON) and HTTP transport over `@std/web`
  `fetch`. Transport is synchronous over `Promise.wait()`: the
  stage-0 backends reject `try`/`catch` around `await` and
  `wait()` inside async functions, and `thenCatch` recoveries do
  not resolve in the JIT subset.
- `download.rnx`: chunk manifest/chunk fetching with CAS sharing,
  manifest digest verification through the checksum package, tar
  header assembly, direct-tree assembly and writing, store-tree
  installation, `ensureRegistryRequirementsIn`, `downloadPackages`,
  `resolveRegistryPackage`, and `vendorPackages` (including the
  `@std/*` checkout staging shortcut). Serial where Rust fetches
  in parallel; results are identical.
- `oci.rnx`: descriptor validation, index parsing, host selection,
  index assembly, blob placement, tar/gzip layer extraction, and
  sysroot/patch fetching.
- `gzip.rnx`: CRC32, stored-block gzip compression, and a full
  DEFLATE inflate (stored, fixed Huffman, and dynamic Huffman).
- `json.rnx`: the registry JSON parser and escaper, ported from
  the Rust `JsonValue` parser (numbers keep their source text).
- `util.rnx`: shared string/path helpers.
- `tools/dump.rnx`: corpus harness. Modes `resolve`, `git`,
  `semver`, `registry`, `probe`, `oci-index`, `oci-assemble`,
  `download`, `gunzip`, and `gzip` print canonical lines a Rust
  oracle binary (temporary, path-depending on `compiler/frontend`)
  mirrors exactly.

## Equivalence evidence

Corpus under `/tmp/opencode/fetchcorpus/` (driver `run_equiv.py`):

- Synthetic projects: a single project mixing semver ranges with a
  seeded local store (compatible pick, engine-blocked, yanked-only,
  withdrawn-only, missing-package E113, alias-with-version and
  alias-chain resolution, vendored override, local git clone, url
  and native dependency errors) and a two-member workspace. With
  `RNX_OFFLINE=1` and the seeded store, resolved dirs/versions and
  every error code, message, and hint match the Rust oracle.
- Real trees: the stdlib workspace (`compiler/stdlib/src`) and the
  selfhost workspace (`compiler/selfhost`) resolve identically,
  including `@std/*` vendor-checkout overrides through
  `RNX_VENDOR_DIR`.
- Pure modes: semver satisfaction tables, registry base expansion,
  cache probes, OCI index parse (good and bad digest), OCI index
  assembly (index bytes, manifest digests, blob hexes), and gzip
  decompression of a flate2-produced fixture all match.
- Network download: a loopback mock registry (discovery, resolve,
  chunk manifest, chunks) serves one package; both implementations
  install byte-identical trees (rehydrated `Project.config`,
  `.rnx-integrity`, chunk contents) into separate cache roots.

22/22 comparisons match. Perf (wall time per dump invocation,
median of the driver runs): the Rust oracle resolves the synthetic
project in about 0.01 s; the rnx dump tool takes about 1.3 s,
dominated by JIT compilation of the whole dump program rather
than resolution itself. The mock-registry download shows the same
split (oracle under 0.1 s, rnx about 1.3 s).

## Transport mapping (reqwest-era Rust to `@std/web`)

- GET/POST JSON, bearer auth, `Accept-Encoding: gzip` on chunk
  manifests, `rnx-registry-spec` header handling, retryable
  statuses (429/502/503/504, up to 3 retries): ported. The Rust
  backoff sleep is not reproduced (no sleep in this path).
- Rust's built-in transport is HTTP/1.1 with connection pooling;
  the CLI installs an HTTP/2 transport for https. `@std/web`
  `fetch` is HTTP/1.1 over TCP/TLS with fresh connections and
  manual redirects (the Rust transport does not follow redirects
  either). A registry that only speaks HTTP/2 fails closed with a
  named transport error (`registry request failed: ...`), never
  silently.
- Bodies are buffered whole in memory; the Rust size caps
  (8 MiB download, 1 MiB chunk, 256 MiB OCI blob) are checked
  after the read instead of during it.
- `origin-direct=1` reads: supported as an explicit `direct`
  flag on manifest/chunk reads with the guarded retry on
  generation errors. The process-global guard object is not
  ported; callers pass the flag per read.
- OCI transport: Rust's built-in is plain http only and refuses
  https with a named error. This port goes through `@std/web`
  fetch, which also covers https (a superset, noted here because
  the wire-visible error for https origins differs).

## Gzip decision

The rnx stdlib has no deflate/gzip today (only stored-block
encoding inside the PNG writer in `@std/app`). Compression here
uses DEFLATE stored blocks with the Rust header/trailer framing
(mtime 0, XFL 2, OS 255, CRC32, ISIZE). Output bytes therefore
differ from Rust flate2 at best compression (263 bytes vs 90
bytes on the test payload, both decompressing to the same data);
byte equality with flate2 is explicitly not claimed. The
equivalence target is decompressability plus round-trip, and
both directions are verified above, including decoding the
Rust fixed-Huffman fixture from `gzip.rs` tests. Any Rust test
asserting exact gzip bytes is deferred with this reason.

## Deliberate differences and deferred work

- Serial chunk/package fetching instead of the Rust thread pools
  (widths 8/16/32). Same results, slower wall time.
- No store index memo (`registry.index.json` is not maintained);
  store lookups scan, which is the Rust fallback path, so answers
  match.
- Store file modes are not forced to 0644/0755, and CAS/direct
  tree writes use plain copies instead of reflink/hardlink
  cloning. Bytes are identical; inode sharing is not.
- `patch::apply` vendor/wrapper roots are parameters
  (`patchVendorRoot`, `""` for none) instead of the Rust global
  registry, so `rnx patch` roots are not consulted by
  `localOverrideDir` unless the caller passes them.
- `vendorPackages` checkout staging uses the ancestor walk for
  `compiler/stdlib/src` only; the Rust compiled-in fallback path
  (relative to the frontend crate at build time) has no rnx
  equivalent and is skipped.
- Native artifact titles for `ensureNodeArtifacts` use the
  dependency `from` titles with `system = false` directly,
  without the Rust native pin/effective-choice resolution.
- Sysroot pack loading/validation (`sysroot::pack::Pack::load`)
  stays with the sysroot work; `downloadSysroot` is not ported.
  `extractPackArchive` and the OCI fetch/assemble paths are.
- `Project.config` writes go through a `sh` printf helper: the
  stage-0 runtime panics (S301) on direct writes and renames to
  protected paths in both `rnx run` and `rnx test`.
- Stage-0 string corruption after subprocess calls: git fetch
  recomputes its result path after the last subprocess, and the
  marker write binds its path before building the marker text.
  Both workarounds are marked in `gitdep.rnx`.
- Git error text gains a `-C <dir>` prefix from the argument form
  described above; the git failure tail is unchanged.
- Store GC, store verify/quarantine, touch-if-stale LRU stamps,
  and the chunk budget semaphore are not ported (no caller in
  this package yet); `casGetUnder`/`casPutUnder` keep the Rust
  size and integrity checks.

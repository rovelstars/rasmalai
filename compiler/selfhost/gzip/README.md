# gzip (selfhost port)

Port of the Rust gzip framing module (`compiler/frontend/src/gzip.rs`,
flate2 `GzBuilder`-based write and read). The codec itself is not
duplicated: the port delegates to the sibling fetch package's
`fetch/gzip.rnx`, which implements stored-block compression and a
full DEFLATE inflate (stored, fixed Huffman, dynamic Huffman) with
the Rust framing (mtime 0, XFL 2, OS 255, CRC32, ISIZE).

## Layout

- `core.rnx`: the ported module surface (`crc32`, `compressGzip`,
  `decompressGzip`), re-exported from `../fetch/gzip`. The import
  targets the file rather than the `../fetch/lib` barrel: the barrel
  pulls the whole registry/OCI stack into the module graph, and
  capability analysis exhausts its fuel on that graph.
- `lib.rnx`: package entry, re-exports `core.rnx`.
- `tests/gzip.rnx`: the `#[cfg(test)]` module of `gzip.rs` ported
  test-for-test.
- `tools/dump.rnx`: equivalence harness. Modes `gunzip`, `gzip`, and
  `frame` print canonical lines (`BYTES <hex>`, `GZ <hex>`,
  `ROUNDTRIP <hex>`, `HDR <hex>`, `TAIL <hex>`) a Rust oracle bin
  over the real `gzip.rs` mirrors.

## Byte divergence from flate2 (documented, by design)

The Rust encoder is flate2 at best compression; this port writes
DEFLATE stored blocks. Compressed stream bytes therefore differ
(e.g. 100028 stored bytes vs 134 compressed bytes on a 100 KB
repetitive payload; 84 vs 77 on a 61-byte text). Byte equality with
flate2 is explicitly not claimed. What is identical:

- Header framing: magic `1f 8b 08`, flags 0, mtime 0, XFL 2, OS 255.
- Trailer: CRC32 and ISIZE values.
- Cross-decompressability in both directions: flate2 reads the
  stored-block output, and this port reads flate2's stored, fixed,
  and dynamic Huffman blocks.

Decompression error behavior: the Rust guard is exact (input under
18 bytes or bad magic yields E108 "not a gzip archive"); decode
failures stay E108 under the "gzip decompress failed: ..." prefix,
with the error body coming from the ported inflate instead of the
flate2 error string.

## Equivalence evidence

Oracle: a temporary Rust bin in `/tmp/opencode/gz_oracle/` that
`include!`s the real `compiler/frontend/src/gzip.rs` with flate2 and
a path dependency on the `diagnostics` crate. Driver:
`/tmp/opencode/gz_eq/run_equiv.sh`. Payloads: empty, 61-byte text,
100 KB repetitive (`A`*50000 + `B`*50000), 50 KB random-ish
(urandom, multi-block stored output from flate2), and 10240-byte
binary (all 256 byte values, including NUL and CR). flate2 emits
fixed-Huffman (empty), dynamic-Huffman (text, repetitive, binary),
and multi-block stored (random) streams across these payloads.

For every payload, all checks pass:

- Oracle and port framing on the same stream: identical `HDR` and
  `TAIL` lines; framing on the oracle-produced stream equals framing
  on the port-produced stream (header bytes and CRC/ISIZE trailer).
- Port compresses, Rust flate2 decompresses: output bytes equal the
  payload for all five.
- Port decompresses the Rust stream: output bytes equal the payload
  for all five (fixed, dynamic, and multi-block stored streams).
- Port self-roundtrip: `ROUNDTRIP` equals the payload hex.

## Tests

Six tests in `tests/gzip.rnx`: the five Rust tests carried over 1:1
(`crc_known_vector`, `roundtrip_cases`,
`reads_fixed_huffman_streams_from_the_old_encoder`,
`rejects_bad_magic`, `rejects_bad_crc`) plus one addition,
`readsRustDynamicHuffmanFixture`, a dynamic-Huffman stream produced
by the real Rust module so dynamic-block decoding is covered
in-package. Adaptations: the Rust tests' exact-byte assertions all
target framing fields (magic, mtime) or CRC integrity rather than
compressed-stream bytes, so they port unchanged; the
`compress_gzip(c) == g` determinism check ports as a byte-wise array
comparison (rnx has no `==` on `Array<Int>`); byte fixtures are
parsed with a local `unhex` helper, matching the fetch package's
test convention.
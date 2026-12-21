# semantic-tokens (selfhost port)

rnx port of `compiler/frontend/src/semantic_tokens.rs`: the AST
visitor that collects parameter spans (`parameterSpans`) and counts
expression/statement nodes (`exprNodeCount`). Built on the sibling
selfhost `lexer` (AST types), `parser` (`parseModule`), and
`diagnostics` packages through relative imports, and on
`@std/collections` through `RNX_VENDOR_DIR`. This tree is
compiler-internal code.

The Rust module carries no `#[cfg(test)]` block. The tests here
cover the visitor through the selfhost parser with exact spans from
a byte-equivalence run against the real Rust module, plus node-count
cases over hand-built expression trees.

Note on scope: the LSP semantic-token legend and the delta encoding
of (line, col, len, type, modifiers) tuples do not live in this
module. They are in `compiler/cli/src/lsp/server.rs`
(`semantic_tokens_json`), which consumes `parameterSpans` for the
LSP `textDocument/semanticTokens/full` response. Porting that
belongs to a future selfhost LSP slice.

Run the tests from this directory:

```sh
RNX_VENDOR_DIR="$PWD/../../compiler/stdlib/src" rnx test
```

## Layout

- `core.rnx`: the ported visitor and node counter.
- `lib.rnx`: public facade, re-exporting `parameterSpans`.
- `tests/semantic-tokens.rnx`: span collection, dedup/sort, skipped
  declarations, and node-count cases.
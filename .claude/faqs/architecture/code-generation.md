## Code Generation

### FFI Bindings Live Upstream Now (2026-07-30)

FFI bindings (`bindings`) and marshaling helpers (`helpers`) are no longer generated or vendored in
this repo at all -- they're a normal dependency on the shared
[`sz-rust-sdk-ffi`](https://github.com/brianmacy/sz-rust-sdk-ffi) crate (git dep pinned to a full
commit SHA), also depended on by Senzing's in-tree Rust binding layer (`senzing-sys` in the G2
repo). To pick up a Senzing SDK version's C-ABI changes, regenerate bindings in that upstream repo,
then bump this repo's `rev` pin.

### Error Categories Come From libSz at Runtime (v5 T16d, 2026-12-02)

No error table is generated or checked in any more: `src/error_category_generated.rs`, the repo's
`szerrors.json` copy and `tools/generate-error-mappings/` are deleted. libSz names each code's
category (`SzError_getCategory`) and each category's parent (`SzError_getCategories`,
`libSzError.h`); `src/error_category_bridge.rs` maps a name to its `SzError` variant, else to its
nearest ancestor's (`SzCloseTimedOutError` has no variant: it is `Retryable`). The test
`every_libsz_category_has_its_own_variant_or_a_listed_parent_mapping` fails unless every listed
category has a variant of its own name, or an entry in
`tests/data/error_categories_mapped_by_parent.yaml` naming the ancestor it maps to (today
`SzDestroyIncompleteError` and `SzCloseTimedOutError`). A new libSz category therefore fails the
test until it gets a variant or an entry: a runtime fallback, a CI decision.

### build.rs

`build.rs` only handles library linking — NO code generation.

See `CODEGEN.md` for the full workflow.

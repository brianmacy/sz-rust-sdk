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
`every_libsz_category_resolves_to_a_known_variant` fails if a listed category maps only to the root.

### build.rs

`build.rs` only handles library linking — NO code generation.

See `CODEGEN.md` for the full workflow.

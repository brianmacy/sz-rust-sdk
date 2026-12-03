# Code Generation

This SDK uses code generation for one component that depends on the Senzing SDK distribution:

1. **FFI Bindings** - bindgen C-ABI declarations, generated and maintained upstream in the shared
   [`sz-rust-sdk-ffi`](https://github.com/brianmacy/sz-rust-sdk-ffi) crate (also depended on by
   Senzing's in-tree Rust binding layer). Not generated in this repo at all anymore.

Error categories are **not generated**: libSz names each error code's category at runtime
(`SzError_getCategory`) and each category's parent (`SzError_getCategories`, `libSzError.h`).
`src/error_category_bridge.rs` maps a category name to its `SzError` variant, else to the variant
of its nearest ancestor category, so a category a new Senzing version adds needs no change here.

The bindings are **checked into source control** (upstream) and **NOT regenerated automatically**
during normal builds. This ensures:

- Fast builds without requiring Senzing SDK headers/data files
- Stable, reviewable generated code
- CI/CD works without full Senzing SDK installation

## FFI Bindings

This repo no longer generates or vendors FFI bindings at all -- `sz-rust-sdk-ffi`'s `bindings`
module (feature `ffi`, default-on) is a normal dependency. To pick up a new Senzing SDK version's
C-ABI surface, regenerate bindings in that upstream repo (see its
`examples/generate_bindings.rs`), then bump this repo's `rev` pin in `Cargo.toml`.

## Workflow

### Normal Development

```bash
git clone <repo>
cargo build    # Just works - no code generation needed
cargo test
```

### After Senzing SDK Upgrade

```bash
# 1. If bindgen-visible C headers changed, regenerate + bump the sz-rust-sdk-ffi pin
#    (see "FFI Bindings" above) -- there's nothing to regenerate in THIS repo.

# 2. Test (error categories come from the linked libSz at runtime)
cargo test
```

## Files

### NOT Generated

- `src/error.rs` - Hand-written error types and hierarchy logic
- `src/error_category_bridge.rs` - Hand-written category name -> `SzError` mapping (see above)
- `build.rs` - Only handles library linking, no code generation

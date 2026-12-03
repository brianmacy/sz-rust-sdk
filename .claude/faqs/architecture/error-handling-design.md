## Error Handling Design

### Flat Enum Over Nested Hierarchy

The Rust SDK uses a **flat enum** (`SzError`) instead of nested enums. This was a deliberate design decision — it allows callers to match on specific error variants (e.g., `SzError::DatabaseTransient`) without knowing the hierarchy.

Category checking is done via `ErrorCategory` enum + `hierarchy()` + `is(ErrorCategory)` methods, giving polymorphic behavior without nesting.

### Return Codes vs Exception Codes

Native Senzing functions return **simple return codes** (0 = success, non-zero = error). These do NOT indicate the error type. You MUST call `getLastExceptionCode()` to get the actual Senzing error code, then map it to the correct `SzError` variant.

**Wrong:**

```rust
match return_code {
    -1 => Err(SzError::unknown(...)),  // WRONG!
}
```

**Correct:**

```rust
if return_code != 0 {
    let actual_code = unsafe { Sz_getLastExceptionCode() };
    Err(SzError::from_code_with_message(actual_code, SzComponent::Engine))
}
```

### Error Code Mappings — By libSz Category Name (v5 T16d, 2026-12-02)

`map_error_code()`/`get_error_hierarchy()` (`src/error_category_bridge.rs`) ask libSz for the code's
category name (`SzError_getCategory`) and map it to the `SzError` variant of that name, walking up
the parents libSz lists (`SzError_getCategories`) to the nearest category with a variant; the
hierarchy is that chain's categories without the root. No code or category table lives in this
crate, so a new Senzing error code or category needs no change here. (History: per-code generated
arms until 2026-07; a generated code->category table from `szerrors.json` until T16d.)

### Each FFI Component Has Its Own Error Functions

- Engine: `Sz_getLastException()` / `Sz_getLastExceptionCode()`
- Config: `SzConfig_getLastException()` / `SzConfig_getLastExceptionCode()`
- ConfigMgr: `SzConfigMgr_getLastException()` / `SzConfigMgr_getLastExceptionCode()`
- Diagnostic: `SzDiagnostic_getLastException()` / `SzDiagnostic_getLastExceptionCode()`
- Product: `SzProduct_getLastException()` / `SzProduct_getLastExceptionCode()`

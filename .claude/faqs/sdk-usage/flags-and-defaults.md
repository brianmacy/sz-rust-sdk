## Flags and Defaults

### Flag Constants

Flags are defined as `SzFlags` bitflags in `src/flags.rs`. Common patterns from code-snippets:

```rust
SzFlags::ADD_RECORD_DEFAULT        // Default for add_record
SzFlags::DELETE_RECORD_DEFAULT     // Default for delete_record
SzFlags::SEARCH_BY_ATTRIBUTES_DEFAULT  // Default for search
SzFlags::SEARCH_BY_ATTRIBUTES_ALL     // All search info
SzFlags::WHY_ENTITY_DEFAULT        // Default for why analysis
SzFlags::EXPORT_DEFAULT            // Default for exports
SzFlags::ENTITY_INCLUDE_RECORD_DATA   // Include raw record data
SzFlags::WITH_INFO                 // Return affected entity info (add/delete/reevaluate)
SzFlags::REEVALUATE_ENTITY_DEFAULT // Default for reevaluate
```

### Using Flags

Most SDK methods take `Option<SzFlags>`. Pass `None` for defaults or `Some(flags)` for specific behavior:

```rust
// Default behavior
engine.add_record("TEST", "1001", record, None)?;

// With info about affected entities
engine.add_record("TEST", "1001", record, Some(SzFlags::WITH_INFO))?;

// Combine flags with bitwise OR
let flags = SzFlags::ENTITY_INCLUDE_RECORD_DATA | SzFlags::WITH_INFO;
```

### WITH_INFO Dispatch on Mutation Methods

Mutation methods (`add_record`, `delete_record`, `reevaluate_record`, `reevaluate_entity`,
`process_redo_record`) branch on `SzFlags::WITH_INFO`:

- **`WITH_INFO` set** — the "with info" FFI entry point is called and the info document
  (affected entities JSON) is returned.
- **`WITH_INFO` not set** — the plain (non-info) FFI entry point is called and the method
  returns the public constant `SZ_NO_INFO` (an empty string).

This matches Python/C# SDK behavior. Do not expect an info document unless you explicitly
pass `SzFlags::WITH_INFO` (fixed in #29/#27 — previously the info path was always used).

### find_path: Avoided Entities and Required Data Sources

`find_path_by_entity_id` / `find_path_by_record_id` pick the native function from the arguments, as
the C# SDK does (an empty set or list counts as "not given"):

| avoid | required data sources | native call               |
| ----- | --------------------- | ------------------------- |
| no    | no                    | `.._V2`                   |
| yes   | no                    | `..WithAvoids_V2`         |
| any   | yes                   | `..IncludingSource_V2`    |

Measured on Senzing 4.5.0.26320 and asserted in `tests/sz_find_path_test.rs`:

- Avoided entities are a preference: a longer path around them wins, but they are used when there is
  no other path. With `SzFlags::FIND_PATH_STRICT_AVOID` the result is no path (empty `ENTITIES`).
- The path must include at least one of the required data sources, even if it gets longer.
- An unknown required data source fails with `UnknownDataSource`.

Both arguments were silently ignored up to and including 4.5.0.

### Data Source: "TEST"

The "TEST" data source is always available — no configuration setup required. Use it for examples and quick tests.

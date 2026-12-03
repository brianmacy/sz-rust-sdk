## internal:// In-Memory Database (v4.3+)

### What is it?

Senzing v4.3 introduced `internal://` as a database connection type. It creates a purely in-memory database that requires no schema setup, no temp files, and no external dependencies like `rusqlite`.

### Connection string

```json
{"SQL": {"CONNECTION": "internal://na:na@/<name>"}}
```

In v5 this is a session setting, and each name is its own in-memory repository: sessions on
different names are isolated (`tests/sz_session_test.rs`).

### Key behaviors

- Each `SzConfigMgr_init` + `Sz_init` pair shares the same in-memory DB **within a single environment lifecycle**
- The DB is in-memory, so it ends with the process. It does **not** end with `destroy()`: measured 2026-11-27 on Senzing 4.5.0.26320, the default config ID and a loaded record were both still there in a new environment created after `destroy()` in the same process (see "Data outlives destroy()" below)
- `get_default_config_id()` returns `Ok(0)` (not `Err`) when no config exists — check for `id == 0`
- Config must be registered via `get_config_manager()` BEFORE calling `get_engine()` (which triggers `Sz_init`)
- Pre-4.3 SDKs will fail with `SENZ0087: Unrecognized database type`

### Initialization order (critical)

```
1. SzEnvironmentCore::get_instance(...)   // SzEnvironment_init (runtime only)
2. env.session_builder()...open()         // SzSession_open; an empty repository opens
3. session.get_config_manager()           // register the default config if id == 0
4. session.reinitialize(id)               // until then the engine reports SENZ9836
5. session.get_engine()
```

Do not rely on a temp environment to carry config into the next one either way: on 4.5.0 the config survives `destroy()`, but the SDK's own docs and tests assumed it did not. Register what an environment needs in that environment (re-registering identical config JSON returns the same config ID).

### Data outlives destroy() within a process

Within one process, `internal://` data loaded before `destroy()` is still present after it. Consequences for tests in one binary:

- Once a data source has been loaded, every later init whose configuration lacks it fails with `SENZ0060|The engine configuration does not match the records loaded into the repository: errors[MISSING DATA_SOURCE X;]`. Deleting the records is not enough; `SzDiagnostic::purge_repository(repository_id)` clears it (`tests/sz_config_id_init_test.rs` purges after loading its alternate data source).
- Records from earlier tests can still be there; use unique record IDs (already the convention).

### When to use sqlite3:// instead

- `test_senz7220.rs` intentionally uses `sqlite3://` to get an empty DB with no config (to trigger the error)
- Production deployments that need persistent data across restarts
- Multi-process scenarios that need shared database access

### Concurrent adds that resolve to one entity fail with SENZ1011 (native race)

On `internal://`, several threads calling `add_record` at the same time for records that resolve to the **same** entity intermittently fail with:

```
SENZ1011|Unique Constraint Violation 'OBS_ENT already exists [obsEntID=N dsrcID=1] - refusing to overwrite a row this operation did not create'
```

Measured 2026-11-22 (4 threads, identical `NAME_FULL`, distinct `RECORD_ID`s):

| Setup                                  | Failures |
| -------------------------------------- | -------- |
| `internal://`, Senzing 4.5.0.26320     | 17/30    |
| `internal://`, 4.6.0.26325 (staging)   | 11/20    |
| `internal://`, 1 thread                | 0/20     |
| `internal://`, 4 distinct people       | 0/30     |
| `sqlite3://` file DB, 4 threads        | 0/20     |

It is a native `internal://` bug, not an SDK one. Tests, doctests and examples that add from several threads must use records that do NOT resolve together (the `SzEnvironmentCore` thread-safety doctest uses four different names for this reason). Use a file-backed database to exercise concurrent same-entity loads.

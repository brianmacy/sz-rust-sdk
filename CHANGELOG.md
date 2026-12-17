# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed (breaking: Senzing v5 multi-repository)

- **Logging is independent of the environment.** `SzLogging` is now a static interface (`pub enum SzLogging {}` with associated functions) instead of a trait reached through `SzEnvironment::get_logging()`: logging is process-global native state with one implementation (libSzLogging), so there is no logging object to create, keep alive or destroy, and no lifetime or ordering requirement between logging, registrations and the environment. The environment uses whatever logging is configured. Removed with no shim: `SzEnvironment::get_logging`, the `SzLogging` and `SzLoggingExt` traits; the closure forms (`register`, `register_thread_local`, `capture_thread_logs`, `set_default`, `forward_to_log`) are associated functions beside the `*_callback` ones. Migration: `env.get_logging()?.set_default_log_level(level)?` becomes `SzLogging::set_default_log_level(level)?`, and `logging.register(..)` becomes `SzLogging::register(..)`.
- **No verbose flag (GDEV-5157).** The native `SzEnvironment_init(module, settings)` no longer takes a verbose argument, so the SDK drops it with no shim or alias: `SzEnvironmentCore::get_instance`, `new`, `SenzingGuard::new` lose their third parameter; `SzEnvironmentCoreBuilder::verbose_logging`, `SzEnvironmentCore::get_verbose_logging` and `ExampleEnvironment::initialize_verbose` are removed. Init now sets the default output to ERROR and the Legacy format unless the application configured logging first. Migration: raise the level through `SzLogging` (`env.get_logging()?.set_default_log_level(SzLogLevel::Debug)?`, or `register*` for a callback); calling a setter before init keeps that configuration. The `sz-rust-sdk-ffi` pin moves to the revision that drops the third init argument.
- **Sessions.** The SDK binds the v5 C API (`SzEnvironment_*`, `SzSession_*`, `SzEngine_*(handle)`, and the plain-named session-free config/diagnostic/product functions: the `_V5` suffix is gone in the v5 C API). New `SzSession` trait and `SzSessionCore` (one repository each), opened with `env.session_builder().name(..).settings(..).config_id(..).open()` (`open()` is `#[must_use]`). `SzEnvironment` now keeps only process-level parts: `is_destroyed`, `get_product`, `get_logging`, `session_builder`, `create_config`, `create_config_from_definition`. `get_engine`, `get_config_manager`, `get_diagnostic`, `get_active_config_id` and `reinitialize` moved to the session; the v4 environment methods, `SzEnvironmentCoreBuilder::config_id`, `get_config_id()` and the subsystem init guards are gone.
- **Ownership.** Engines, config managers and diagnostics hold only the session handle (no `Arc`). Dropping or `close()`-ing the session closes it at once; derived objects then fail with `SzError::SessionClosed`. `close(self)` returns the native result as `Result<(), SzSessionCloseError>`: on SENZ9833 (a call outlived the close timeout; the session stays open and faulted, and nothing closes it when that call returns) the error gives the session back (`into_session()`) for a retry; `?` into `SzError` drops it, which closes it again. A retried close can return SENZ9818 (`SessionClosed`) when a concurrent destroy or close finished the session in between: the session is closed, so callers treat it as success. `Drop` never closes twice: SENZ9818 counts as success, SENZ9820 (drop inside a call on the session, e.g. a log callback) is recorded and the native close completes when the call exits.
- **Environment.** `destroy` holds the singleton lock across the native destroy, so `get_instance` never returns an environment whose native side is gone. A log callback that calls `destroy`, `get_instance` or `get_existing_instance` while its own thread runs the environment's init or destroy gets `CloseInCall` at once (as the native environment does for a re-entrant destroy) instead of blocking on that lock; `try_get_instance` returns `None` there. A `SzEnvironmentCore::new` value (no native ownership) refuses to open sessions (`Configuration`). Dropping a session inside a call on it (SENZ9820) is silent. `get_instance` initializes the runtime eagerly (`SzEnvironment_init`) and stores the instance only on success; different runtime settings for the active environment is a `Configuration` error. `destroy(&self)` closes every session regardless of `Arc` count. Runtime settings take the runtime groups only; repository groups (`SQL`, `ER`, ...) go to the session (SENZ9810 otherwise).
- **Errors.** New `SessionClosed` (9818), `SessionCapReached` (9819), `CloseInCall` (9820) and `SessionFaulted` (9824) variants and categories; 9832 (destroy incomplete, "call destroy again") and 9833 (close timed out: close the session again) map to `Retryable`; `SzComponent::{Environment, Session}`; session errors name the session.
- **Error mapping by libSz category name.** An error maps to the `SzError` variant of the category libSz names for its code (`SzError_getCategory`), else to the variant of its nearest ancestor category (`SzError_getCategories` parents), so new Senzing error codes and categories need no SDK change. The generated code table (`error_category_generated.rs`), the `szerrors.json` copy and `tools/generate-error-mappings` are removed. `SessionCapReached` now also `is(ErrorCategory::Retryable)` and `SessionFaulted` `is(ErrorCategory::Unrecoverable)`. A test fails unless every libSz category has a variant of its own name or an entry in `tests/data/error_categories_mapped_by_parent.yaml` (today 9832's and 9833's).
- **Categories of the other v5 codes.** Codes that mapped to `Unknown` now map by meaning: 9825 (another repository's ID) `Configuration`; 9821, 9822 (a call made from inside another call, e.g. a callback), 9823 (session name taken), 9828, 9830 (handle not open), 9831 (environment already initialized) `BadInput`; 9827, 9829 (export / config cap) `Retryable`. Code matching `SzError::Unknown` for these must match the new variant (or `error_code()`).
- **Diagnostic.** `purge_repository(expected_repository_id)`: pass the `repositoryId` from `get_repository_info()`; another ID is refused (SENZ9825).
- **Sessions never cross-check repositories.** A second session on a repository already open in the process now opens (SENZ9826 is gone from libSz), as does a session on another repository with the same identity. `SzSessionCache` still opens each repository once and shares it.
- **Repository identity.** The session setting `STORE.TENANT_UUID` (passed through unchanged; no API change) provisions a new repository's identity or, on a later open, must match it (SENZ9825 `Configuration`; a malformed value is SENZ9837 `BadInput`). `get_repository_info()` adds `tenantUuid`, the identity as lowercase UUID text. Test `tenant_uuid_provisions_and_checks_the_repository`.
- **Config manager.** `create_config`/`create_config_from_definition` moved to the environment (process-level); new `check_config_for_process` (metaphone/runtime compatibility). `import_datastore_snapshot(&session, path)` checks the snapshot config before setting it as default, so a mismatch leaves the default unchanged; `export_datastore_snapshot(&session, path)`.
- **Logging on the v5 libSzLogging API.** Every call is allowed at any time, from any thread, including from inside a callback: the 4.5.0 usage rule and the SDK's "inside a callback" refusals are gone. The former `SZ-FUTURE` stubs are wired to native: `SzLogRegistration::set_level` / `level` (`SzLogging_setCallbackLevel` / `getCallbackLevel`), thread-local registrations and `capture_thread_logs` (`SZ_LOG_SCOPE_THREAD`), `SzLogOutput::append_file` (`SZ_LOG_OUTPUT_FILE_APPEND`), `get_default_output` / `get_default_format` / `get_default_log_level`, and the `int` status returns (a file native cannot open is `BadInput` from native's -2; the SDK no longer pre-opens the path). Closures are freed by the native release hook: dropping a registration inside a callback, or replacing a default callback, no longer leaks the closure. `SzLogRecord::session()` / `SzLogEntry.session` name the session a record came from (size-checked); records always carry `timestamp()` and `thread_id()`. A file default output is flushed by `destroy()`. No logging test is ignored any more.
- **Engine.** `find_path` passes the avoid/required entity JSON to the native call; `ExportHandle` is `u64`.
- Tooling: `run_all_code_snippets.sh` answers `y` on stdin (the `purge_repository` prompt); `deny.toml` drops the unused `Zlib` allowance.
- Tests, examples, code snippets and doctests ported to sessions; new `tests/sz_session_test.rs` and `tests/sz_session_lifecycle_test.rs`.

### Added

- **`SzSessionCache` (v5 F3, farm deployments).** `SzSessionCache::new(env, settings_provider, idle)` and `get(repository) -> SzResult<Arc<SzSessionCore>>`: opens a repository's session on first use (the provider supplies its settings and credentials on each open; the cache stores none), reuses it, and at `PIPELINE.MAX_CONCURRENT_SESSIONS` closes the least-recently-used idle session and retries the open once; with every session busy it returns `SessionCapReached` (SENZ9819). A session is busy while its `Arc` is held outside the cache or a call on it is running. `trim_idle()` closes sessions not handed out within the idle limit (no background thread). `invalidate(repository)` sheds a session (e.g. after `SessionFaulted`); a session the SDK saw fault (SENZ9824) is restarted by the next `get`. A shed session that is still busy, or whose close timed out (SENZ9833), is _retired_: never handed out, keeps its cap slot, closed by the first trim, eviction (after every idle session) or get that finds it free; a get of it meanwhile fails fast with `Retryable` coded SENZ9833, so a `get` of a retired session never waits a close timeout (a `get` at the cap closes the least-recently-used idle session inline, and that close can wait if a bare-engine call starts on it meanwhile). Call `invalidate` while still holding the failed session's `Arc`. Native open/close and the provider run outside the cache lock; a per-repository busy mark keeps concurrent gets from opening one repository twice. `len`, `is_empty`, `contains`. Example `session_cache`; tests `tests/sz_session_cache_test.rs` (own binary: cap 2, 1 s close timeout; the faulted-session test needs the `sqlite3` CLI).
- `SzSessionCore::calls_in_flight()` and `is_faulted()`: the SDK counts each native call on a session through any derived engine, config manager or diagnostic (an atomic shared with the session, not an `Arc` of it), and marks the session faulted when a call returns `SessionFaulted` (SENZ9824).
- `SzEnvironmentCore::builder()` (`SzEnvironmentCoreBuilder`: `module_name`, `settings`, `config_id`, `build`) — parity with `SzCoreEnvironment.newBuilder().configId(..)` in the Java/C#/Swift SDKs. With `config_id` set, the engine starts with `Sz_initWithConfigID` and the diagnostic with `SzDiagnostic_initWithConfigID` instead of the datastore default. `build()` returns the active singleton like `get_instance`, and returns `Configuration` if a requested config ID differs from the active environment's (use `reinitialize` to switch). `get_instance` is unchanged.
- `SzEnvironmentCore::get_config_id()`: the config ID the engine and diagnostic initialize with (the builder's, then the last successful `reinitialize`); `None` = datastore default.

### Fixed

- `SzSessionCore::close` leaked the session's tracking (`Arc` count stayed 2) on every close; it now releases what it consumes. Its docs say not to `?` a timed-out close (SENZ9833): keep the session from `into_session()` and close it again. `SzSessionCache` puts a session whose close timed out back as retired (unit test). The category bridge test checks the variant actually produced. A failed environment init leaves the thread free for the next lifecycle call (test).
- `get_diagnostic()` never initialized the diagnostic (`SzDiagnostic_init`), and `reinitialize()` never re-initialized it (`SzDiagnostic_reinit`). It now runs `SzDiagnostic_init` (or `SzDiagnostic_initWithConfigID`) once, like the other subsystems, without starting the engine (as in Java/C#). `reinitialize()` re-inits the diagnostic when it is initialized, and a diagnostic started later uses the reinitialized ID.
- A failed subsystem init (`Sz_init`, `SzConfigMgr_init`, `SzProduct_init`, `SzDiagnostic_init`) lost its native error: every caller got a code-less `Unrecoverable("Sz_init failed: … (code: N)")`. Every caller now gets the native code, component and error category (for example `Configuration`, code 7221, for an unregistered config ID). An invalid settings string (interior NUL) is returned as `StringConversion`.

- Flaky `SzEnvironmentCore` thread-safety doctest (`src/core/environment.rs`): its 4 threads added records with the same name, and on the `internal://` in-memory database concurrent adds that resolve to one entity fail with `SENZ1011 OBS_ENT already exists` (native race, 17/30 runs on Senzing 4.5.0; file-backed sqlite 0/20). The doctest now adds four different people. FAQ `internal-database.md` records the measurements.
- Code snippet `information/get_license`: the parsed view read fields the `getLicense` response does not have (`billing.billingType`, `contract.id`/dates, `expirationWarningDays`, `warning`), so most lines never printed. It now prints the documented fields (`customer`, `contract`, `licenseType`, `licenseLevel`, `issueDate`, `expireDate`, `recordLimit`, `advSearch`). This also clears the CodeQL `rust/cleartext-logging` alert on the dead `billingType` line.

### Changed

- Error taxonomy regenerated from the released Senzing 4.5.0 `szerrors.json` (4.5.0.26320; 456 → 467 codes). Codes 38 and 39 now map to `NotFound` (were `Unknown`). New codes: 1020 `DatabaseConnectionLost`; 1021, 1022 `Database`; 2295, 2296, 7248, 9221 `Configuration`; 7512, 7513, 9502, 9503, 9807 `Unknown`. Code 7211 was removed upstream and now falls back to `Unknown`.
- FAQ MCP server synced to the-faq-mcp reference: `mcp<2` pinned in the PEP 723 header (mcp 2.x removed `mcp.server.fastmcp`, so the unpinned server failed to start), background re-index so edited FAQs are served without a restart, and the reference `.mcp.json` launcher (repo-root resolution; `.claude/.faq-venv` → `uv run --script` → `python` fallback).
- FAQ reminder hooks vendored at `.claude/hooks/faq-reminder.sh` and wired in `.claude/settings.json`: `PreCompact` asks to write down what was learned; `UserPromptSubmit` (at most hourly) asks to consult, then write.
- CI: `ci.yml` pins `actions/checkout` and `dtolnay/rust-toolchain` to commit SHAs (with version comments for Dependabot), matching `docs.yml` and `security.yml`.
- Removed the unused `thiserror` dependency.
- Docs: `examples/README.md` lists the Logging and Snapshot examples; `code-snippets/README.md` and `RUN_CODE_SNIPPETS.md` list the logging, error-handling and `lifecycle_patterns` snippets (26 total); `RUN_EXAMPLES.md` and both `run_all_examples*.sh` cover all 33 examples (`--all-features`, so `forward_to_log` runs); `OVERVIEW.md` lists logging.
- Dependabot groups updates into one PR per ecosystem (cargo, github-actions): separate cargo PRs each rewrite `Cargo.lock` and `supply-chain/imports.lock`, so each merge conflicted the next.
- Dependencies: libc 0.2.191, serde_json 1.0.154 (Dependabot #52, #53). `cargo vet` trusts libc's crates.io trusted publisher `github:rust-lang/libc` (libc moved off the rust-lang-owner account at 0.2.191).
- Dependencies: log 0.4.35 (Dependabot #59). `cargo vet` trusts log's crates.io trusted publisher `github:rust-lang/log` (log moved off KodrAus personal publishing at 0.4.35).

## [4.5.0] - 2026-11-20

### Added

- **Minimum Senzing version is now 4.5.0**: the crate binds the Senzing 4.5.0 logging API (`libSzLogging.h`, first shipped in 4.5.0).
- **Senzing 4.5.0 usage rule** (documented, not enforced): change registrations, the default callback, output or format only while no engine threads are running — before the first engine initialization or after `destroy()`. `set_default_log_level` / `get_effective_log_level` are safe at any time.
- `SzLogging` (`SzEnvironment::get_logging`, also works after `destroy()`) over Senzing's native libSzLogging. All state stays native: no Rust registry, dispatch or formatting.
  - Closure API on `SzLoggingExt`: `register`, `set_default` (closure form of `set_default_callback`), `register_thread_local`, `capture_thread_logs`. Boxed API on `SzLogging`: `register_callback`, `register_thread_local_callback`, `set_default_callback`.
  - RAII `SzLogRegistration` (drop unregisters; bind it to a name, `let _ = ..` drops it at once).
  - Default output `SzLogOutput` (stderr, stdout, file, null), `set_default_format`, `set_default_log_level`, `get_effective_log_level`.
  - Types `SzLogLevel`, `SzLogFormat` (`Display`/`FromStr`), `SzLogOutput`, `SzLogCallbackOptions` and `SzLogEntry` (`#[non_exhaustive]`), `SzLogRecord` (borrowed), `SzLogCapture`; `SzLogLevel::ALL` / `SzLogFormat::ALL` are slices.
- `SzLogCallbackOptions::new(level)` (and a bare `SzLogLevel`) defaults to the `Bare` format: the record already carries level and module, and `Legacy` would stamp them twice when forwarded.
- `set_default_output(SzLogOutput::file(path))` opens the path for append first (creating missing parent directories, as native does) and returns `BadInput` naming the path and the I/O error if it cannot be opened (4.5.0 reports no status).
- Optional cargo feature `log`: `SzLoggingExt::forward_to_log(min_level)` forwards records to the `log` facade (target `senzing::<module>`, `Bare` message), and `log::Level::try_from(SzLogLevel)` (`Critical` -> `Error`, `Off` is an error). Example `forward_to_log`. CI tests run with `--all-features`.
- Documented: flushing (4.5.0 `destroy()` does not flush a file output; replace the output first), `verbose_logging` vs. user configuration, native level spellings (`warning`/`DBUG` vs. `as_str()`), and `SzLogRecord::thread_hash()` as the 4.5.0 per-thread handle.
- Panics in callbacks never unwind into native code (payloads are dropped; with `panic = "abort"` a panicking callback aborts). Dropping a registration inside a callback deactivates and leaks its closure; a replaced default callback is leaked (4.5.0 has no release hook).
- Needs Senzing >= 4.5.1 / 4.6.0 (final signatures; returns `SzError::Configuration` naming the native function until then, record `timestamp()` / `thread_id()` return `None`; stubs marked `SZ-FUTURE(...)`): per-callback `set_level` / `level`, the default-state getters, append mode, status-code error reporting, sink changes from inside a callback, and thread-local registrations (`register_thread_local*`, `capture_thread_logs`: 4.5.0 accepted them but never delivered, so they now return the error instead; GDEV-4960).
- `SzLogRecord::timestamp()` has the platform's `SystemTime` precision (100 ns on Windows); `timestamp_ns()` is exact.
- Examples `verbose_toggle`, `module_stats`, `stream_to_channel`, `default_output_file`, `jsonl_file`, `forward_to_log`; code snippet `logging/log_callback`.
- CI: Linux tests re-enabled (`test-linux`, Senzing 4.5.0 from the apt repo, `senzingsdk-runtime` + `senzingsdk-setup`); main now requires lint, test-linux/macos/windows, audit, deny, vet and build-docs to pass.

### Changed

- Supply chain (`supply-chain/`): `cargo vet` now imports the Mozilla, Google, ISRG, Bytecode Alliance, Zcash, Embark, Actix, Ariel OS and Fermyon audit sets and has 33 `cargo vet trust` entries for reputable publishers (dtolnay, BurntSushi, Darksonn, Amanieu, kennykerr, mbrubeck, rust-lang-owner, KodrAus, taiki-e, matklad), each noting its evidence. Exemptions regenerated and pruned: 35 fully audited / 3 exempted (was 0 / 38); each remaining exemption has a `notes` justification. The `log` publisher trust is `safe-to-deploy` (it is now an optional normal dependency).

## [4.3.2] - 2026-07-30

### Added

- `SzEnvironment::export_datastore_snapshot` / `import_datastore_snapshot` — persist an `internal://` in-memory datastore to a single portable, version-checked file and restore it into a fresh environment without re-ingesting the source data. The snapshot captures the active configuration plus every record's original mapped JSON; restore re-registers the configuration and re-adds the records so the engine reproduces the same resolution state. Records are stored as portable JSON, so snapshots are CPU- and OS-independent. Adds the `snapshot_restore` example. (#13)

### Changed

- FFI/marshaling core (C-ABI bindings + `str`↔C helpers) and error-taxonomy codegen extracted into the shared, git-pinned `sz-rust-sdk-ffi` crate (github.com/brianmacy/sz-rust-sdk-ffi), replacing the previously independently-vendored/maintained copies also used by Senzing's in-tree Rust binding layer (`senzing-sys` in the G2 repo). No public API change. (#33)

## [4.3.1] - 2026-07-08

### Added

- `SENZING_DIR` env var support for Windows/Scoop path detection in `build.rs`, `helpers.rs`, and generator scripts
- Multi-platform CI: real SDK install and `cargo test` on Linux, macOS, and Windows
- Versioning convention documented: major.minor = minimum Senzing SDK version, patch = Rust SDK-specific
- `SZ_NO_INFO` public constant — the empty info result returned by mutation methods when `SzFlags::WITH_INFO` is not requested

### Changed

- Dependency updates: `serde_json` 1.0.150, `serial_test` 3.5.0, `bitflags` 2.13.0, `actions/checkout` v6 → v7

### Fixed

- `add_record`, `delete_record`, `reevaluate_record`, `reevaluate_entity`, and `process_redo_record` now honor `SzFlags::WITH_INFO` — without it they call the non-info FFI entry point and return `SZ_NO_INFO` (empty string), matching Python/C# SDK behavior (#29, #27)
- `load_with_info` and `redo_with_info_continuous` examples now actually request `SzFlags::WITH_INFO` instead of passing empty flags

## [4.3.0] - 2026-05-14

Version numbering now aligns with Senzing SDK versions. Targets Senzing v4.3.

### Added

- Support for official Senzing Homebrew cask (`senzing/senzingsdk`) with auto-detection in `build.rs` and `ExampleEnvironment`
- Windows installation docs for official Scoop bucket (`Senzing/scoop-senzingsdk`)
- `build.rs` adds Homebrew `sqlite` and `openssl@3` lib paths to resolve missing rpath in macOS 4.3 cask
- `ExampleEnvironment` uses `internal://` in-memory database (v4.3+) — no temp files or schema setup
- Runnable doc examples on all public trait methods (121 doc tests) - converted from `ignore` to runnable or `no_run`
- Safety documentation on `destroy()` warning against `ptr::read` in `Drop` impls (causes double-free / heap corruption) and recommending `Option<Arc<...>>` + `.take()` or `SenzingGuard`
- "Why Use This Instead of a Custom Drop" section on `SenzingGuard` docs
- Cross-references between `destroy()`, `Drop`, and `SenzingGuard` documentation
- FAQ MCP server with 9 articles covering architecture, build, SDK usage, testing, and troubleshooting
- `find_path_by_record_id` method on `SzEngine` trait for path finding using record keys instead of entity IDs
- `find_network_by_record_id` method on `SzEngine` trait for network discovery using record keys instead of entity IDs

### Fixed

- `unregister_data_source` JSON wrapping bug in config.rs - data source name now correctly wrapped in JSON object
- **BREAKING**: Renamed `close_export` to `close_export_report` to align with C#/Java/Python SDK naming conventions

### Removed

- `rusqlite` dependency — replaced by `internal://` in-memory database

### Changed

- Path detection order: official cask paths checked before legacy unofficial tap (fallback preserved)
- Updated .gitignore for project-specific patterns
- **BREAKING**: Renamed `find_path` to `find_path_by_entity_id` to clarify it operates on entity IDs (matches C#/Java/Python SDKs)
- **BREAKING**: Renamed `find_network` to `find_network_by_entity_id` to clarify it operates on entity IDs (matches C#/Java/Python SDKs)
- **BREAKING**: Renamed `build_out_degree` parameter to `build_out_degrees` on network methods (matches C#/Java/Python SDKs)

## [0.11.1] - 2026-02-06

### Added

- `SzErrorInspect` trait for cross-error-type inspection of Senzing errors in wrapped chains (`Box<dyn Error>`, custom enums, etc.)
- `SzError::find_in_chain()` static method to locate an `SzError` in any error's `source()` chain
- `SzErrorInspect::sz_error()`, `is_sz_retryable()`, `is_sz_unrecoverable()`, `is_sz_bad_input()`, `is_sz(ErrorCategory)` methods
- Error handling code-snippets: `error_inspection` and `retry_with_backoff`
- Comprehensive documentation and examples for error chain inspection
- 11 new unit tests for `SzErrorInspect` trait

## [0.11.0] - 2026-02-06

### Added

- `ErrorCategory` enum for explicit error hierarchy tracking
- `hierarchy()` method on `SzError` to return error category chain
- `is(ErrorCategory)` method for polymorphic error category checking
- Code generation script for error mappings (`scripts/generate_error_mappings.rs`)
- Generated error code mapping file (`src/error_mappings_generated.rs`) with 456 Senzing error codes
- `CODEGEN.md` documentation explaining code generation workflow
- `szerrors.json` copied from Senzing SDK distribution for error code generation
- Comprehensive error hierarchy tests (18 new tests)
- Error code mapping validation tests covering all 456 error codes

### Fixed

- `ExampleEnvironment::get_configuration()` now validates `SENZING_ENGINE_CONFIGURATION_JSON` contains `SQL.CONNECTION` before using it, preventing "Unrecognized database type" errors from incomplete config

### Changed

- `from_code_with_message()` now uses generated mappings from `szerrors.json` (more accurate than range-based mappings)
- Error code mappings are now generated from `szerrors.json` instead of hardcoded
- Build script (`build.rs`) no longer performs code generation - only handles library linking
- Code generation follows same pattern as FFI bindings (checked into version control, manually regenerated)
- Error code 33 now correctly maps to `NotFound` instead of generic `BadInput`

## [0.10.0] - 2026-02-05

### Changed

- **BREAKING**: Renamed `why_entity` to `why_entities` to correctly reflect that it compares TWO entities
- **BREAKING**: Unified `get_entity` and `get_entity_by_record` into single `get_entity(EntityRef, flags)` function
- **BREAKING**: Unified `find_interesting_entities_by_entity_id` and `find_interesting_entities_by_record` into single `find_interesting_entities(EntityRef, flags)` function
- **BREAKING**: Error variants now use `ErrorContext` struct instead of individual fields (enables error code/component preservation)
- **BREAKING**: Error variant matching syntax changed from `SzError::BadInput { message, .. }` to `SzError::BadInput(ctx)`
- Fixed error code 10 to map to `RetryTimeoutExceeded` instead of `BadInput`
- Fixed error code 87 to map to `Unhandled` instead of `BadInput`
- Fixed error codes 1006-1007 to map to `DatabaseConnectionLost` instead of generic `Database`
- Fixed error code 1008 to map to `DatabaseTransient` instead of generic `Database`
- Narrowed `NotInitialized` error code range to only codes 48, 49, 50, 53 (was 47-63)

### Added

- New `EntityRef` enum to specify entity by ID or by record key (data source + record ID)
- `EntityRef::Id(EntityId)` variant for entity ID references
- `EntityRef::Record { data_source, record_id }` variant for record key references
- `From<EntityId>` trait implementation for automatic conversion to `EntityRef::Id`
- `ErrorContext` struct to reduce error code duplication and preserve error metadata
- `SzError::error_code()` method to retrieve native Senzing error codes
- `SzError::component()` method to identify which SDK component generated the error
- `SzError::message()` method to extract error message string
- `SzError::category()` method to get error classification ("database", "license", etc.)
- `SzError::severity()` method to get error severity level ("critical", "high", "medium", "low")
- `SzError::is_database()` method to catch all database-related errors
- `SzError::is_license()` method to catch all license-related errors
- `SzError::is_configuration()` method to catch all configuration-related errors
- `SzError::is_initialization()` method to catch all initialization-related errors
- `SzError::with_source()` builder method for adding error sources
- `SzResultExt` trait with `.or_retry()`, `.filter_retryable()`, and error checking methods
- `#[non_exhaustive]` attribute to `SzError` enum for future API stability

### Removed

- `get_entity_by_record()` - replaced by `get_entity(EntityRef::Record {...})`
- `find_interesting_entities_by_entity_id()` - replaced by `find_interesting_entities(EntityRef::Id(...))`
- `find_interesting_entities_by_record()` - replaced by `find_interesting_entities(EntityRef::Record {...})`

### Migration Guide

```rust
// Old API
engine.why_entity(id1, id2, flags)?;
engine.get_entity(entity_id, flags)?;
engine.get_entity_by_record("TEST", "123", flags)?;
engine.find_interesting_entities_by_entity_id(entity_id, flags)?;
engine.find_interesting_entities_by_record("TEST", "123", flags)?;

// New API
engine.why_entities(id1, id2, flags)?;  // Plural: compares TWO entities
engine.get_entity(entity_id.into(), flags)?;
engine.get_entity(EntityRef::Record { data_source: "TEST", record_id: "123" }, flags)?;
engine.find_interesting_entities(entity_id.into(), flags)?;
engine.find_interesting_entities(EntityRef::Record { data_source: "TEST", record_id: "123" }, flags)?;
```

## [0.9.1] - 2026-01-26

### Fixed

- **Critical**: ARM Linux (aarch64-unknown-linux-gnu) portability bug in error.rs
- Changed buffer type from hardcoded `i8` to platform-agnostic `c_char` type
- SDK now compiles on all supported platforms: x86_64/aarch64 on Linux/macOS/Windows

### Notes

- Apple Silicon uses signed char (i8) deviating from ARM standard
- ARM Linux uses unsigned char (u8) following ARM ABI specification
- Fix ensures portability across all architectures without platform-specific conditionals

## [0.8.0] - 2026-01-24

### Changed

- Test databases now created from SQL schema instead of copying template files
- Removed dependency on `SENZING_TEMPLATE_DB` environment variable
- Database schema read from `SENZING_RESOURCEPATH/schema/szcore-schema-sqlite-create.sql`

### Added

- `rusqlite` dependency for database creation from SQL schema
- `Zlib` license added to allowed licenses in `deny.toml`

### Notes

- Tests are now more self-contained and don't require pre-existing template databases
- Only `SENZING_RESOURCEPATH` environment variable needed for schema location

## [0.7.0] - 2026-01-24

### Changed

- Replaced static `destroy_global_instance()` with instance method `destroy(self: Arc<Self>)`
- Uses `Arc::try_unwrap` for safe ownership-based cleanup
- `destroy()` only succeeds when caller holds sole reference to the environment
- Removed `destroy(&mut self)` from `SzEnvironment` trait (incompatible with Arc pattern)

### Added

- `test_destroy_ownership_semantics` test validating Arc ownership cleanup behavior

### Notes

- Calling `destroy()` with other Arc references outstanding returns an error
- Environment is restored to singleton storage if destroy fails
- Proper Rust ownership semantics prevent destroying while others hold references

## [0.6.0] - 2026-01-23

### Added

- `Send + Sync` bounds on `SzEnvironment`, `SzEngine`, `SzProduct`, and `SzDiagnostic` traits
- Enables sharing engine instances across threads with `Arc<dyn SzEngine>`
- Supports rayon parallel workloads without per-item `get_engine()` calls

### Notes

- `SzConfig` and `SzConfigManager` intentionally do NOT have `Send + Sync` bounds
- Configuration operations should be coordinated, not parallelized
- `get_engine()` cost is negligible (~2-10ns) even when called repeatedly

## [0.5.0] - 2026-01-17

### Fixed

- **Critical**: 9 FFI signature mismatches with actual Senzing C headers causing undefined behavior
- `why_entities` now correctly passes flags (uses V2 helper)
- `why_records` now correctly passes flags (uses V2 helper)
- `why_record_in_entity` now correctly passes flags (uses V2 helper)
- `why_search` now correctly passes flags (uses V2 helper)
- `get_record` now correctly passes flags (uses V2 helper)
- `how_entity` now correctly passes flags (uses V2 helper)
- `find_path` now correctly passes flags (uses V2 helper)
- `process_redo_record` signature fixed (C API has no flags parameter)
- Export functions (`export_json_entity_report`, `export_csv_entity_report`, `fetch_next`, `close_export`) now use correct handle types
- `Sz_getActiveConfigID` now uses correct out-parameter pattern
- Buffer size types in error handling changed from `i64` to `usize`
- Rust 2024 unsafe block compliance in FFI helpers

### Changed

- FFI bindings now auto-generated from Senzing C headers using bindgen
- Removed manual `bindings.rs` in favor of `bindings_generated.rs`
- Memory free function changed from `Sz_free` to `SzHelper_free`

### Added

- `scripts/generate_bindings.rs` for regenerating FFI bindings
- Support for `SENZING_SDK_PATH` environment variable override
- Result processing macros for each component type

## [0.4.0] - 2026-01-16

### Fixed

- `search_by_attributes` now correctly applies flags when `search_profile` is None (uses V2 helper)
- `get_entity` now correctly applies flags parameter (was ignored, uses V2 helper)
- `get_entity_by_record` now correctly applies flags parameter (was ignored, uses V2 helper)
- `get_virtual_entity` now correctly applies flags parameter (was ignored, uses V2 helper)

### Changed

- `get_virtual_entity` now supports multiple record keys (previously limited to single record)

### Added

- FFI bindings for `Sz_searchByAttributes_V2_helper`, `Sz_getEntityByEntityID_V2_helper`, `Sz_getEntityByRecordID_V2_helper`, `Sz_getVirtualEntityByRecordID_V2_helper`

## [0.3.0] - 2026-01-16

### Changed

- Rewrite flags.rs to match C# SDK v4 exactly with correct bit positions
- Update examples and tests for new flag constant names (`*_DEFAULT` → `*_DEFAULT_FLAGS`)

### Added

- 18+ missing flags: `WITH_INFO`, `INCLUDE_FEATURE_SCORES`, `FIND_PATH_STRICT_AVOID`, `SEARCH_INCLUDE_STATS`, `ENTITY_INCLUDE_RECORD_TYPES`, `ENTITY_INCLUDE_INTERNAL_FEATURES`, `ENTITY_INCLUDE_FEATURE_STATS`, and more
- `Once` guards for thread-safe ConfigMgr and Product initialization
- Concurrent initialization tests in sz_environment_test.rs
- Homebrew vs Linux installation paths documented in CLAUDE.md

### Fixed

- Incorrect composite flag definitions and bit positions
- Race condition in component initialization

## [0.2.0] - 2026-01-16

### Added

- Cargo.toml metadata for crates.io publishing (repository, homepage, documentation)
- CHANGELOG.md for version history tracking
- Homebrew installation path auto-detection in build.rs
- Stale files check in /prep command
- `simple_usage` example demonstrating the enforced trait pattern
- Platform-specific installation documentation (Linux vs macOS/Homebrew)

### Changed

- **Breaking**: All Core types except `SzEnvironmentCore` are now private
- Users must access SDK components through traits (`Box<dyn SzEngine>`, etc.)
- `get_config_manager()` no longer requires `Sz_init`, enabling config setup before engine initialization
- Updated prep command environment variables for Homebrew Senzing installation
- Fixed template database path to use `resources/templates/G2C.db`

### Removed

- Unused `SzConfigManagerCore::new()` method (use `get_config_manager()` instead)
- Unused `SzProductCore::new()` method (use `get_product()` instead)

## [0.1.0] - 2026-01-16

### Added

- Initial Rust SDK release with 100% API parity with C# Senzing v4 SDK
- Core trait definitions: `SzEngine`, `SzConfig`, `SzConfigManager`, `SzDiagnostic`, `SzProduct`, `SzEnvironment`
- Core implementations: `SzEngineCore`, `SzConfigCore`, `SzConfigManagerCore`, `SzDiagnosticCore`, `SzProductCore`, `SzEnvironmentCore`
- FFI bindings to native Senzing library (internalized, not public API)
- Comprehensive error hierarchy matching C# SDK exceptions:
  - `SzError::BadInput` with `NotFound` and `UnknownDataSource` variants
  - `SzError::Configuration`
  - `SzError::Retryable` with `DatabaseConnectionLost`, `DatabaseTransient`, `RetryTimeoutExceeded` variants
  - `SzError::Unrecoverable` with `Database`, `License`, `NotInitialized`, `Unhandled` variants
  - `SzError::ReplaceConflict`
  - `SzError::EnvironmentDestroyed`
- `SzFlags` bitflags for operation control with all flag groups from C# SDK
- Prelude module for convenient imports
- Database isolation helpers (`ExampleEnvironment`) for safe testing
- 223 tests covering all SDK functionality
- 16 runnable examples demonstrating SDK usage
- Code snippets organized by category
- GitHub Pages documentation deployment
- Singleton pattern for `SzEnvironmentCore` with thread-safe access

### Security

- Proper error code retrieval using `getLastExceptionCode()` instead of mapping return codes directly
- No exposure of internal FFI bindings to public API

[4.3.2]: https://github.com/brianmacy/sz-rust-sdk/compare/v4.3.1...HEAD
[4.3.1]: https://github.com/brianmacy/sz-rust-sdk/compare/v4.3.0...v4.3.1
[4.3.0]: https://github.com/brianmacy/sz-rust-sdk/compare/v4.2.0...v4.3.0
[4.2.0]: https://github.com/brianmacy/sz-rust-sdk/compare/v0.11.1...v4.2.0
[0.11.1]: https://github.com/brianmacy/sz-rust-sdk/compare/v0.11.0...v0.11.1
[0.11.0]: https://github.com/brianmacy/sz-rust-sdk/compare/v0.10.0...v0.11.0
[0.9.1]: https://github.com/brianmacy/sz-rust-sdk/compare/v0.9.0...v0.9.1
[0.9.0]: https://github.com/brianmacy/sz-rust-sdk/compare/v0.8.0...v0.9.0
[0.8.0]: https://github.com/brianmacy/sz-rust-sdk/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/brianmacy/sz-rust-sdk/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/brianmacy/sz-rust-sdk/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/brianmacy/sz-rust-sdk/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/brianmacy/sz-rust-sdk/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/brianmacy/sz-rust-sdk/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/brianmacy/sz-rust-sdk/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/brianmacy/sz-rust-sdk/releases/tag/v0.1.0

# Senzing Rust SDK

A Rust SDK for the Senzing Entity Resolution Engine, providing safe and idiomatic Rust bindings to the native Senzing library.

## Overview

This SDK provides Rust developers with access to Senzing's powerful entity resolution capabilities through a type-safe, memory-safe interface. It follows the same architectural patterns as the official C# SDK while leveraging Rust's ownership system and error handling.

## Features

- **Type-Safe FFI Bindings** - Safe Rust wrappers around native Senzing functions
- **Thread Pool Scaling** - Real OS thread scaling with per-thread engine instances
- **High Performance** - Thread-safe engine operations designed for parallel processing
- **Comprehensive Error Handling** - Structured error types with detailed error messages
- **Database Isolation** - Automatic test database isolation for concurrent testing
- **Entity Resolution** - Add, search, and resolve entities across data sources
- **Datastore Snapshot / Restore** - Persist an `internal://` in-memory datastore to a portable file and warm-start a later run without re-ingesting the source data
- **Configuration Management** - Manage Senzing configurations and data sources
- **Performance Diagnostics** - Built-in performance testing and monitoring
- **Memory Safety** - No manual memory management required

## Architecture

The SDK is organized into several core components:

- **`SzEnvironment`** - Main entry point and factory for SDK components
- **`SzEngine`** - Core entity resolution operations (add, search, resolve)
- **`SzConfig`** - Configuration management and data source registration
- **`SzConfigManager`** - Configuration lifecycle management
- **`SzDiagnostic`** - System diagnostics and performance testing
- **`SzProduct`** - Version and license information

## Prerequisites

- Rust 1.88+ (2024 edition)
- Senzing v4 SDK
- Senzing v5 (the `SzEnvironment_*` / `SzSession_*` C API: one environment, one session per repository; `ExampleEnvironment` opens per-name `internal://` in-memory repositories)

### Platform-Specific Installation

#### macOS (Homebrew)

Install the official Senzing SDK cask:

```bash
brew tap senzing/senzingsdk https://github.com/Senzing/homebrew-senzingsdk
brew install --cask senzingsdk
```

Senzing installs to `/opt/homebrew/opt/senzing/er/` (Apple Silicon) or `/usr/local/opt/senzing/er/` (Intel).

**Required environment variables (for library loading):**

```bash
export DYLD_LIBRARY_PATH=/opt/homebrew/opt/senzing/er/lib
```

The macOS 4.3 cask is missing rpath entries for its OpenSSL and SQLite dependencies.
The SDK's `build.rs` handles this automatically, but at runtime you may also need:

```bash
export DYLD_LIBRARY_PATH="/opt/homebrew/opt/senzing/er/lib:/opt/homebrew/opt/sqlite/lib:/opt/homebrew/opt/openssl@3/lib"
```

Or source the provided setup script which handles this:

```bash
source "$(brew --prefix)/opt/senzing/er/setupEnv"
```

#### Windows (Scoop)

Install the Senzing SDK via [Scoop](https://scoop.sh/):

```pwsh
scoop bucket add senzingsdk https://github.com/Senzing/scoop-senzingsdk
scoop install senzingsdk/senzingsdk
```

Scoop automatically sets `SENZING_DIR` and adds the library directory to `PATH`.

#### Linux

Install Senzing following the [official instructions](https://senzing.com/). Senzing typically installs to `/opt/senzing/er/`.

**Required environment variable (for library loading):**

```bash
export LD_LIBRARY_PATH=/opt/senzing/er/lib
```

Senzing engine configuration is passed programmatically as a JSON string — see [Quick Start](#quick-start) and the [Senzing engine configuration tutorial](https://www.senzing.com/docs/tutorials/senzing_engine_config/).

### Build Configuration

The SDK's `build.rs` automatically detects Senzing in these locations (in order):

1. `SENZING_LIB_PATH` environment variable (if set)
2. Official Homebrew cask: `/opt/homebrew/opt/senzing/er/lib`
3. Official Homebrew cask (Intel): `/usr/local/opt/senzing/er/lib`
4. Legacy unofficial Homebrew tap: `.../senzing/runtime/er/lib`
5. Default Linux: `/opt/senzing/er/lib`

On macOS, `build.rs` also adds Homebrew's `sqlite` and `openssl@3` library paths
to resolve missing rpath entries in the Senzing 4.3 cask.

To override, set `SENZING_LIB_PATH` before building:

```bash
export SENZING_LIB_PATH=/custom/path/to/senzing/lib
cargo build
```

## Installation

Add this to your `Cargo.toml`:

```toml
[dependencies]
sz-rust-sdk = { git = "https://github.com/brianmacy/sz-rust-sdk", tag = "v4.5.0" }
```

### Versioning

The SDK version tracks the minimum Senzing SDK version it supports: **major.minor** matches the Senzing SDK version, **patch** is Rust SDK-specific. For example, `4.3.1` requires Senzing SDK v4.3+ and is the first Rust SDK patch release for that series.

## Quick Start

```rust
use sz_rust_sdk::prelude::*;

fn main() -> SzResult<()> {
    // Runtime settings: the process-level groups only (paths vary by platform - see
    // Prerequisites above). The environment initializes the runtime once per process.
    let runtime = r#"{
        "PIPELINE": {
            "CONFIGPATH": "/opt/homebrew/opt/senzing/er/resources/templates",
            "RESOURCEPATH": "/opt/homebrew/opt/senzing/er/resources",
            "SUPPORTPATH": "/opt/homebrew/opt/senzing/data"
        }
    }"#;
    let env = SzEnvironmentCore::get_instance("my-app", runtime)?;

    // One session per repository: its settings are the session groups (SQL, ER, ...)
    let session = env
        .session_builder()
        .name("customers")
        .settings(r#"{"SQL": {"CONNECTION": "internal://na:na@/customers"}}"#)
        .open()?;

    // Register a data source and make it the repository's default config
    let config = env.create_config()?;
    config.register_data_source("CUSTOMERS")?;
    let config_mgr = session.get_config_manager()?;
    let config_id = config_mgr.set_default_config(&config.export()?, Some("Added CUSTOMERS"))?;
    session.reinitialize(config_id)?;

    // Engines, config managers and diagnostics come from the session
    let engine = session.get_engine()?;
    // Add a record
    let record = r#"{"NAME_FULL": "John Smith", "EMAIL_ADDRESS": "john@example.com"}"#;
    engine.add_record("CUSTOMERS", "CUST001", record, None)?;

    // Search for similar entities
    let search_attrs = r#"{"NAME_FULL": "Jon Smith"}"#;
    let results = engine.search_by_attributes(search_attrs, None, None)?;

    println!("Search results: {}", results);
    Ok(())
}
```

### Sessions (v5)

One process holds one `SzEnvironmentCore` and any number of sessions, one per repository, each
with its own ER config. The environment keeps only process-level parts (`get_product`,
`create_config`); everything that touches a repository lives on the session. Logging is not part
of the environment at all: see [Logging](#logging).

- **Ownership.** The session owns what is derived from it, and nothing derived keeps it alive:
  engines, config managers and diagnostics hold only the session handle. Dropping the session
  closes it at once; calls through objects derived from it then fail with
  `SzError::SessionClosed`. `session.close()` does the same and returns the native result; when a
  call outlived the close timeout (SENZ9833, `Retryable`) the error gives the session back
  (`into_session()`) so the close can be retried. Do not `?` that error: the session it carries
  is dropped, and the drop closes again and waits a second timeout. Keep it and close it once the
  call returns.
- **Config per session.** `session_builder().config_id(id)` opens a session on a registered config
  other than the repository default; `session.reinitialize(id)` switches one session in place
  without touching the others; `session.get_active_config_id()` returns the one it runs.
- **Destroy.** `env.destroy()` closes every open session, whoever still holds them. The runtime
  settings cannot change for the life of the process (SENZ9814 after a destroy).
- **Errors.** `SessionClosed` (SENZ9818), `SessionCapReached` (SENZ9819, past
  `PIPELINE.MAX_CONCURRENT_SESSIONS`), `CloseInCall` (SENZ9820: close or drop inside a call on the
  same session, such as a log callback; the session closes when that call exits) and
  `SessionFaulted` (SENZ9824); SENZ9832/9833 are `Retryable`.
- **Session cache (farms).** `SzSessionCache::new(env, settings_provider, idle)` serves a process
  that can be asked for any repository: `get(repository)` opens the session on first use and hands
  every caller the same `Arc`; at `PIPELINE.MAX_CONCURRENT_SESSIONS` it closes the least recently
  used idle session and retries once, else returns `SessionCapReached`; `trim_idle()` closes
  sessions idle past the limit (no background thread). A session is busy, never closed, while its
  `Arc` is held elsewhere or a call on it runs (`session.calls_in_flight()`, counted by the SDK
  across derived engines). A faulted session (`session.is_faulted()`, set when a call returns
  SENZ9824) is restarted by the next `get`; `invalidate(repository)` sheds one on demand (call it
  while still holding the failed session's `Arc`). A shed session that is still busy, or whose
  close timed out, is retired: never handed out, closed by the first pass that finds it
  free; a `get` of it meanwhile fails fast (`Retryable`, SENZ9833). The settings provider supplies
  each repository's settings and credentials on open; the cache stores none. See
  `examples/initialization/session_cache.rs`.
- **Purge.** `diagnostic.purge_repository(id)` takes the `repositoryId` from
  `get_repository_info()`; another ID is refused before anything is deleted (SENZ9825).
- **Repository identity.** `"STORE": {"TENANT_UUID": "<uuid>"}` in the session settings gives a
  new repository that UUID as its identity at the first open. An open with a UUID is refused
  (SENZ9825, `Configuration`) when the repository already holds another identity, including one a
  first open without a UUID generated; a malformed UUID is `BadInput` (SENZ9837). Without the
  setting, the first open generates an identity and later opens accept it. `get_repository_info()`
  reports it as `tenantUuid` (lowercase) beside `repositoryId`.

## Usage Pattern

The SDK follows a "concrete entry point, trait interfaces" pattern:

| Component           | Type                               | Purpose                                          |
| ------------------- | ---------------------------------- | ------------------------------------------------ |
| `SzEnvironmentCore` | Concrete struct                    | Entry point - use `get_instance()` to initialize |
| `SzSessionCore`     | Concrete struct                    | One repository - from `env.session_builder()`    |
| `SzEngine`          | Trait (`Box<dyn SzEngine>`)        | Entity resolution operations                     |
| `SzConfig`          | Trait (`Box<dyn SzConfig>`)        | Configuration editing                            |
| `SzConfigManager`   | Trait (`Box<dyn SzConfigManager>`) | Configuration lifecycle                          |
| `SzDiagnostic`      | Trait (`Box<dyn SzDiagnostic>`)    | Diagnostics and performance                      |
| `SzProduct`         | Trait (`Box<dyn SzProduct>`)       | Version and license info                         |

This allows your code to depend on traits rather than concrete implementations, improving testability and flexibility.

## Examples

The SDK includes comprehensive examples demonstrating various use cases:

### Basic Operations

- **`minimal_test`** - Basic SDK functionality verification
- **`basic_usage`** - Simple entity operations
- **`complete_workflow`** - End-to-end entity resolution workflow

### Entity Management

- **`load_records`** - Loading and managing entity records
- **`delete_records`** - Deleting records and observing impact
- **`search_records`** - Searching and finding entities
- **`snapshot_restore`** - Snapshot an `internal://` datastore to a file and warm-start a fresh environment from it

### Configuration

- **`register_data_sources`** - Adding new data sources
- **`manage_configuration`** - Configuration lifecycle management

### Performance & Diagnostics

- **`check_datastore_performance`** - Performance benchmarking
- **`engine_priming`** - Engine optimization
- **`session_cache`** - Farm process: `SzSessionCache` opens sessions on demand and sheds idle ones

### Logging

- **`verbose_toggle`** - Toggle verbosity at runtime from SIGUSR1/SIGUSR2 via a watcher thread
- **`module_stats`** - Count log messages per module and level in a callback
- **`stream_to_channel`** - Stream JSONL log lines to a dev console through a bounded channel
- **`default_output_file`** - Send the default output to a file (truncate, then append)
- **`jsonl_file`** - Write the default output to a JSONL file
- **`forward_to_log`** - Forward Senzing's records to the `log` crate (`cargo run --example forward_to_log --features log`)

Run examples with:

```bash
cargo run --example minimal_test
cargo run --example register_data_sources
cargo run --example load_records
```

## Code Snippets

The SDK provides comprehensive code snippets organized by category, providing complete feature parity with C# v4 code snippets:

### Information Retrieval

- **`information/get_version`** - Retrieve SDK and engine version information
- **`information/get_license`** - Display licensing details and limits
- **`information/database_demo`** - Database operations demonstration

### Initialization & Configuration

- **`initialization/environment_and_hubs`** - Environment setup and management
- **`initialization/engine_priming`** - Engine performance optimization
- **`initialization/purge_repository`** - Repository cleanup operations
- **`configuration/init_default_config`** - Default configuration setup
- **`configuration/register_data_sources`** - Data source registration

### Loading Operations

- **`loading/load_records`** - Basic record loading
- **`loading/load_via_loop`** - Batch loading with monitoring
- **`loading/load_via_loop_threadpool`** - Thread pool batch loading

### Search Operations

- **`searching/search_records`** - Entity search by attributes
- **`searching/search_threadpool`** - Thread pool search operations
- **`searching/why_search`** - Understanding search results

### Deletion Operations

- **`deleting/delete_records`** - Basic record deletion
- **`deleting/delete_via_loop`** - Batch deletion with retry logic

### Redo Processing

- **`redo/load_with_redo_via_loop`** - Loading with redo processing phases
- **`redo/redo_continuous`** - Continuous redo monitoring
- **`redo/redo_continuous_via_futures`** - Thread pool redo processing
- **`redo/redo_with_info_continuous`** - Comprehensive redo tracking

### Error Handling

- **`error_handling/error_inspection`** - Inspect Senzing errors in mixed error chains with `SzErrorInspect`
- **`error_handling/retry_with_backoff`** - Retry retryable Senzing errors with exponential backoff

### Stewardship Operations

- **`stewardship/force_resolve`** - Manual entity resolution forcing
- **`stewardship/force_unresolve`** - Manual entity separation

### Logging

- **`logging/log_callback`** - Receive Senzing log messages in a closure callback

Run all code snippets with:

```bash
./run_all_code_snippets.sh
```

Run individual snippets with:

```bash
cd code-snippets/rust/snippets/[category]/[example]
cargo run
```

## Development

### Building

```bash
cargo build
cargo build --release
```

### Testing

```bash
# Run all tests
cargo test

# Include the optional `log` feature (what CI runs)
cargo test --all-features

# Run with output
cargo test -- --nocapture
```

### Code Quality

```bash
# Format code
cargo fmt

# Run linter
cargo clippy --all-targets --all-features -- -D warnings
```

### Documentation

```bash
# Build and open documentation
cargo doc --open
```

## Error Handling

The SDK provides structured error types with a category hierarchy and
chain-walking inspection.

### Senzing-only functions

When a function only calls Senzing APIs, it returns `SzResult<T>` and you
can match on error variants or use classification methods directly:

```rust
use sz_rust_sdk::prelude::*;
use std::thread;
use std::time::Duration;

fn add_with_retry(engine: &dyn SzEngine, json: &str, max_retries: u32) -> SzResult<String> {
    let mut attempt = 0;
    loop {
        match engine.add_record("CUSTOMERS", "1", json, None) {
            Ok(info) => return Ok(info),
            Err(ref e) if e.is_retryable() && attempt < max_retries => {
                attempt += 1;
                eprintln!("Retryable (attempt {attempt}/{max_retries}): {e}");
                thread::sleep(Duration::from_millis(100 * 2u64.pow(attempt)));
            }
            Err(e) => return Err(e),
        }
    }
}
```

Every `SzError` belongs to a hierarchy. Use `is()` for polymorphic checks —
a `DatabaseTransient` error matches both its specific category and its
parent `Retryable` category:

```rust
use sz_rust_sdk::prelude::*;

let err = SzError::database_transient("Deadlock");
assert!(err.is(ErrorCategory::DatabaseTransient));
assert!(err.is(ErrorCategory::Retryable));
```

### Functions that mix Senzing with other error types

When a function calls both Senzing and non-Senzing operations, Rust's `?`
operator needs a single error type. The standard approach is
`Result<T, Box<dyn Error>>` (or `anyhow::Result<T>`, or a custom enum).
The `SzErrorInspect` trait — automatically implemented for all error
types — walks the error chain to find and inspect any embedded `SzError`:

```rust
use sz_rust_sdk::prelude::*;
use std::fs;

fn load_from_file(
    engine: &dyn SzEngine,
    path: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let data = fs::read_to_string(path)?;         // io::Error on failure
    engine.add_record("TEST", "1", &data, None)?;  // SzError on failure
    Ok(())
}
```

At the call site, `SzErrorInspect` methods find the `SzError` inside
any wrapper. They return `false` for non-Senzing errors like `io::Error`:

```rust
# use sz_rust_sdk::prelude::*;
# fn load_from_file(engine: &dyn SzEngine, path: &str)
#     -> Result<(), Box<dyn std::error::Error + Send + Sync>> { Ok(()) }
# fn example(engine: &dyn SzEngine) {
match load_from_file(engine, "data.json") {
    Ok(()) => println!("Done"),
    Err(ref e) if e.is_sz_retryable() => eprintln!("Retry: {e}"),
    Err(ref e) if e.is_sz(ErrorCategory::NotFound) => eprintln!("Not found: {e}"),
    Err(ref e) if e.is_sz_unrecoverable() => eprintln!("Fatal: {e}"),
    Err(e) => eprintln!("Error: {e}"),
}
# }
```

Use `sz_error()` to extract the underlying `SzError` for detailed inspection:

```rust
# use sz_rust_sdk::prelude::*;
fn log_error(err: &(dyn std::error::Error + 'static)) {
    match err.sz_error() {
        Some(sz) => {
            eprintln!("[{}] {}", sz.category(), sz.message());
            if let Some(code) = sz.error_code() {
                eprintln!("  native code: {code}");
            }
        }
        None => eprintln!("Non-Senzing error: {err}"),
    }
}
```

### `SzErrorInspect` reference

| Method                  | Returns            | Description                                              |
| ----------------------- | ------------------ | -------------------------------------------------------- |
| `sz_error()`            | `Option<&SzError>` | First `SzError` in the chain, or `None`                  |
| `is_sz_retryable()`     | `bool`             | Chain contains a retryable Senzing error                 |
| `is_sz_unrecoverable()` | `bool`             | Chain contains an unrecoverable Senzing error            |
| `is_sz_bad_input()`     | `bool`             | Chain contains a bad-input Senzing error                 |
| `is_sz(category)`       | `bool`             | Chain contains an `SzError` matching the `ErrorCategory` |

## Logging

`SzLogging` is a static interface over Senzing's native logger (libSzLogging): there is no
logging object to create, keep alive or destroy. All logging state is native and process-global,
independent of any environment, so configure it before, during or after an environment's life and
the environment uses whatever is configured. Each registration is one native registration, and the
returned `SzLogRegistration` unregisters when dropped; it has no ordering requirement against the
environment.

```rust
use sz_rust_sdk::prelude::*;

// Before any environment exists, to capture its initialization messages.
let registration = SzLogging::register(SzLogLevel::Info, |record| {
    println!("[{}] {} {}", record.level(), record.module(), record); // Bare: message text only
})?;
let env = ExampleEnvironment::initialize("my-app")?; // or SzEnvironmentCore::get_instance(..)
let session = ExampleEnvironment::open_session(&env, "my-repo")?; // the open is logged
let engine = session.get_engine()?;
// ... work ... (record.session() names the session a record came from)
drop(engine);
env.destroy()?;                       // closes the session
drop(registration);

SzLogging::set_default_output(SzLogOutput::file("/var/log/senzing/sz.log"))?;
SzLogging::set_default_format(SzLogFormat::Jsonl)?;
SzLogging::set_default_log_level(SzLogLevel::Warn)?;
```

**Any call, any time, any thread.** Every `SzLogging` call (registering, unregistering, changing
levels, replacing the default output, format or callback) may be made at any time, from any
thread, including while other threads log and from inside a callback.

**Recipes**

| Goal | Call |
|---|---|
| Silence Senzing | `SzLogging::set_default_output(SzLogOutput::Null)?` |
| Verbose for debugging | `SzLogging::set_default_log_level(SzLogLevel::Trace)?`, or `registration.set_level(SzLogLevel::Trace)?` for one callback |
| JSONL to a file | `set_default_output(SzLogOutput::file(path))?` and `set_default_format(SzLogFormat::Jsonl)?` (either order) |
| Keep earlier lines | `set_default_output(SzLogOutput::append_file(path))?` |
| Logs of one request | `let capture = SzLogging::capture_thread_logs(SzLogLevel::Debug)?; ...; capture.finish()` |
| Route by repository | `record.session()` (JSONL lines carry `"session"`) |
| Forward to the `log` crate | feature `log`: `let fwd = SzLogging::forward_to_log(SzLogLevel::Info)?;` (target `senzing::<module>`) |
| Callbacks as the only sink | `set_default_output(SzLogOutput::Null)?`, then `register(..)` / `forward_to_log(..)` |

**Registrations:** bind them to a name — `let _ = SzLogging::register(..)` drops (unregisters) it
immediately. `SzLogCallbackOptions::new(level)` (and a bare `SzLogLevel`) uses the `Bare` format:
the record carries level and module, so the message has no prefix. `set_default(level, closure)`
makes a closure the default output. `get_default_output` / `get_default_format` /
`get_default_log_level` read the defaults back.

**Closure lifetime:** native frees each closure exactly once, when nothing can call it any more.
Dropping a registration outside a callback waits for in-flight calls, so the closure is gone when
`drop` returns; inside a callback it returns at once and native frees the closure when the last
call finishes. A replaced default callback is freed the same way.

**Flushing:** a file default output is flushed when the output is replaced, when the environment
is destroyed, and at process exit. A path native cannot open returns `BadInput`, and the previous
output is kept.

**Initialization and the default output:** environment initialization (`SzEnvironment_init`) takes
no verbose flag; it sets the default output to level ERROR and the Legacy format unless you
configured them first. Raise the level with `set_default_log_level`. `set_default_log_level`, `set_default_format` and `set_default_callback` count as
configuration; `set_default_output` and `register*` do not. Opening a session does not touch
logging.

**Level names in files:** native spells levels its own way. JSONL `severity` is `trace`, `debug`,
`info`, `warning`, `error`, `critical`; Legacy tags are `TRCE`, `DBUG`, `INFO`, `WARN`, `ERR`,
`CRIT`. `SzLogLevel::as_str()` gives `TRACE`/`DEBUG`/`WARN`/..., so parse with
`"warning".parse::<SzLogLevel>()` (case-insensitive) rather than comparing against `as_str()`.

**Records** carry `timestamp()` (UTC), `thread_id()` (the OS thread), `session()` and the
`thread_hash()` from the module. JSONL timestamps are UTC ISO-8601 with a trailing `Z`; Legacy and
Default text use local time. Thread-local registrations follow the OS thread: drop them before
the thread exits.

**Callbacks** run on the logging thread, concurrently across threads: keep them fast, never call
engine methods from them, and never close or drop a session or destroy the environment from them
(a callback can run inside a call on that session: closing it there is `SzError::CloseInCall`).
Messages logged while a callback runs are not delivered to callbacks again. A panic in a callback
is caught at the FFI boundary.

## Database Isolation

The SDK automatically provides database isolation for testing:

- Uses `internal://na:na@/<name>` in-memory repositories — no temp files or schema setup
- Each session name gets its own repository (`helpers::test_repo_settings(name)`); sessions on
  different names are isolated
- No manual database management required
- Safe for concurrent test execution

## Configuration

Senzing engine configuration is a JSON string passed to the initialization function. See the [Senzing engine configuration tutorial](https://www.senzing.com/docs/tutorials/senzing_engine_config/) for full details.

The JSON contains `PIPELINE` paths and a `SQL` connection. In v5 they split by tier: the
runtime groups (`PIPELINE`, ...) go to `SzEnvironmentCore::get_instance`, and the session groups
(`SQL`, `HYBRID`, `DATA_ENCRYPTION`, `ER`, `LDR`, `STORE`) go to `session_builder().settings(..)`;
a group in the wrong tier is SENZ9810. For testing and examples,
use `internal://` (v4.3+) for a zero-setup in-memory database. For production, use
SQLite or a full database:

**macOS (Homebrew):**

```json
{
  "PIPELINE": {
    "CONFIGPATH": "/opt/homebrew/opt/senzing/er/resources/templates",
    "RESOURCEPATH": "/opt/homebrew/opt/senzing/er/resources",
    "SUPPORTPATH": "/opt/homebrew/opt/senzing/data"
  },
  "SQL": { "CONNECTION": "internal://" }
}
```

**Linux:**

```json
{
  "PIPELINE": {
    "CONFIGPATH": "/etc/opt/senzing",
    "RESOURCEPATH": "/opt/senzing/er/resources",
    "SUPPORTPATH": "/opt/senzing/data"
  },
  "SQL": { "CONNECTION": "internal://" }
}
```

You can also set the `SENZING_ENGINE_CONFIGURATION_JSON` environment variable with this JSON string. The SDK's `ExampleEnvironment` helper automatically builds appropriate settings for development and testing using `internal://`.

## Contributing

1. Ensure all tests pass: `cargo test`
2. Run code quality checks: `cargo clippy` and `cargo fmt`
3. All examples must run successfully
4. Follow Rust best practices and the existing code patterns

## License

Apache-2.0. See [LICENSE](LICENSE) for details.

## Support

For questions about Senzing entity resolution concepts, see the [Senzing documentation](https://senzing.zendesk.com/).

For issues with this Rust SDK, please file an issue in this repository.

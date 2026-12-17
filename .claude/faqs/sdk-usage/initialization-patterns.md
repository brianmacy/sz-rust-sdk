## Initialization Patterns

### ExampleEnvironment (for examples and tests)

The simplest way to get a working environment:

```rust
use sz_rust_sdk::helpers::ExampleEnvironment;
use sz_rust_sdk::prelude::*;

let env = ExampleEnvironment::initialize("my-app")?;
let engine = env.get_engine()?;
```

`ExampleEnvironment` auto-detects Senzing paths, uses an `internal://` in-memory database (v4.3+), sets up initial configuration, and returns an `Arc<SzEnvironmentCore>`. No temp files or schema setup required.

### SenzingGuard (RAII cleanup)

```rust
let env = SenzingGuard::from_env(ExampleEnvironment::initialize("my-app")?);
let engine = env.get_engine()?;
// Cleanup happens automatically when guard drops
```

### Manual Initialization

```rust
let settings = r#"{"PIPELINE": {...}, "SQL": {"CONNECTION": "..."}}"#;
let env = SzEnvironmentCore::get_instance("my-app", settings, false)?;
let engine = env.get_engine()?;
// ...
env.destroy()?;
```

### Explicit Configuration ID (builder)

```rust
let env = SzEnvironmentCore::builder()
    .module_name("my-app")
    .settings(settings)
    .config_id(config_id) // ConfigId or Option<ConfigId>
    .build()?;            // same singleton as get_instance
```

- With a config ID, the engine inits with `Sz_initWithConfigID` and the diagnostic with `SzDiagnostic_initWithConfigID`; without one, `Sz_init` / `SzDiagnostic_init` (datastore default).
- Inits stay lazy: an unregistered ID surfaces at the first `get_engine()` / `get_diagnostic()` as `Configuration` SENZ7221.
- `build()` refuses (`Configuration`) a config ID that differs from the active singleton's `get_config_id()`; switch with `reinitialize(id)`.
- `reinitialize(id)` starts the engine if needed, then `Sz_reinit`, then `SzDiagnostic_reinit` if the diagnostic is initialized; on success `get_config_id()` becomes `Some(id)` and later diagnostic inits use it.

### Subsystem Init Guards

Each native `*_init` (`Sz_init`, `SzConfigMgr_init`, `SzProduct_init`, `SzDiagnostic_init`) runs once behind an `InitGuard` (`src/core/environment.rs`): other threads block until it finishes, and a failure is replayed to every caller with its native code, component and category. `get_diagnostic()` does not start the engine (Java/C# parity).

### Logging (static, not on the environment)

`SzLogging` is a static interface (`pub enum SzLogging {}` with associated functions), not an environment component: the environment has no logging getter. Logging is process-global native state, so call it with no environment: `SzLogging::register(..)`, `SzLogging::set_default_output(..)`, `SzLogging::set_default_log_level(..)`. The environment uses whatever is configured.

On Senzing 4.5.0 the usage rule still holds, because it follows Senzing threads, not an object: change registrations, the default callback, output or format only before the first initialization of **any** subsystem (`get_engine()` → `Sz_init`, `get_diagnostic()` → `SzDiagnostic_init`, `get_config_manager()` → `SzConfigMgr_init`, `get_product()` → `SzProduct_init`) or after `destroy()`. So register before init and drop registrations after `destroy()`.

- Breaking the rule is undefined behavior inside native: 4.5.0 rebuilds the sink list unlocked while logging threads iterate it (only `addSink`/`removeSink` take native's registry mutex; `setDefaultCallback`, `setDefaultFormatter` and `SzLogging_setDefaultOutput` change it without it, the last replacing `sinks[0]` at `libSzLogging.cpp@4.5.0:136-150`; `setLogLevel` only reads the list and sets atomic levels). GDEV-4960 fixes it natively.
- The SDK's file pre-check for `set_default_output` opens in native's mode (write+create+truncate, `basic_file_sink_mt(path, true)`), never append: an append-only file passes an append open but fails native's, which then keeps the old sink while the call returns `Ok`.
- Don't call `SzLogging` functions while holding a lock the callback also takes: native can log synchronously into a callback during a locked call (failure paths), which then deadlocks.
- 4.5.0 native bug (fixed natively in v5): the default *callback* sink is `base_sink<null_mutex>` (`SzLogPlugin.cpp@4.5.0:206`) and the `Default` format's spdlog `pattern_formatter` rewrites a cached timestamp in every `format()`, so a default callback + `Default` format races when threads log at once. Use Bare/Legacy/JSONL there; registered callbacks (Default → stateless `%v`) and stderr/file/null outputs are unaffected.
- The SDK serializes all its sink-touching calls under one process-wide lock (`SINK_LOCK`, `src/core/logging.rs`), so `set_default_log_level` and `get_effective_log_level` are safe at any time, even with logging threads running. A per-thread flag lets a callback that native runs synchronously during a locked call (e.g. `setDefaultOutput` logging "Failed to create file log sink") call those two without self-deadlock.
- Native's `user_data` points at a `CallbackShell` that is leaked on purpose (two words): 4.5.0 `removeSink` returns without removing once static destruction started, and never waits for invocations on other threads. The shell's one-word state (ACTIVE bit + in-flight count) drops the closure exactly once, when deactivated and idle. Two separate atomics (`active`, `in_flight`) are NOT enough: a finishing invocation can decrement to 0, a new one increment and see `active`, unregister see 1 in flight, and the finishing one then see `!active` and drop the closure the new one is running.
- A registration dropped inside a callback leaves an inactive native registration for the rest of the process (native still formats each record for it; its min level keeps the effective level lowered); its closure is dropped once idle.

### Key Points

- `get_instance()` is a singleton — returns the same `Arc` for the same process
- `ExampleEnvironment` is `#[doc(hidden)]` — internal helper, not public API
- Each `get_engine()` call returns a new engine instance suitable for one thread
- Always `destroy()` or use `SenzingGuard` for cleanup

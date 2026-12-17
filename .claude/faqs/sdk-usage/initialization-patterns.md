## Initialization Patterns (v5: environment + sessions)

One process holds one `SzEnvironmentCore` (the runtime: support/config paths, plugins, license,
logging) and one `SzSessionCore` per repository. Engines, config managers and diagnostics come
from the session; the environment keeps only `get_product`, `create_config` and
`create_config_from_definition`. Logging is not on the environment: `SzLogging` is a static
interface (`SzLogging::register(..)`), usable before, during and after any environment.

### ExampleEnvironment (for examples and tests)

```rust
use sz_rust_sdk::helpers::ExampleEnvironment;
use sz_rust_sdk::prelude::*;

let env = ExampleEnvironment::initialize("my-app")?;               // runtime settings only
let session = ExampleEnvironment::open_session(&env, "my-repo")?;  // internal://na:na@/my-repo
let engine = session.get_engine()?;
```

`ExampleEnvironment` auto-detects Senzing paths and returns an `Arc<SzEnvironmentCore>`.
`open_session` opens a per-name `internal://` in-memory repository and registers a default config
(TEST data source) if it has none; `open_session_with_data_sources` adds more. `test_repo_settings`
returns the session settings it uses (or the session groups of `SENZING_ENGINE_CONFIGURATION_JSON`).

### SenzingGuard (RAII cleanup)

```rust
let env = SenzingGuard::from_env(ExampleEnvironment::initialize("my-app")?);
let session = ExampleEnvironment::open_session(&env, "my-repo")?;
// destroy runs when the guard drops; it closes every open session
```

### Manual Initialization

```rust
let runtime = r#"{"PIPELINE": {...}}"#;                     // runtime groups only
let env = SzEnvironmentCore::get_instance("my-app", runtime)?;
let session = env
    .session_builder()
    .name("customers")                                     // unique among open sessions
    .settings(r#"{"SQL": {"CONNECTION": "..."}}"#)        // session groups only
    .config_id(config_id)                                  // optional: not the repo default
    .open()?;
// ...
session.close()?;   // or drop(session)
env.destroy()?;
```

- A settings group in the wrong tier is SENZ9810 (runtime groups: PIPELINE, ...; session groups:
  SQL, HYBRID, DATA_ENCRYPTION, ER, LDR, STORE).
- `get_instance` initializes the runtime eagerly and stores the instance only on success, so a
  failed init is never cached: every caller gets the native error.
- The runtime settings are fixed for the life of the process: `get_instance` with different
  settings is a `Configuration` error; after `destroy()`, SENZ9814.
- A repository with no registered config still opens (so its config manager can register one);
  its engine reports SENZ9836 until `session.reinitialize(id)`.

### Config per session

- `session.reinitialize(id)` switches one session in place; other sessions keep their config.
- `session.get_active_config_id()` is the config the session runs.
- Opening the same repository twice opens a second session (sessions never cross-check repositories; each keeps
  its own caches, as two processes would); a name already open is SENZ9823.

### Lifetimes

- Derived objects hold only the session handle: dropping or closing the session makes them fail
  with `SessionClosed` (SENZ9818). `destroy()` closes every session, whoever holds them.
- Dropping or closing a session inside a call on it (a log callback) is SENZ9820 (`CloseInCall`):
  the close completes when that call exits. `Drop` records it and does not close again.
- `open()` is `#[must_use]`: `open()?.get_engine()?` leaves an engine on a closed session.

### Key Points

- `get_instance()` is a singleton: the same `Arc` for the same process
- `ExampleEnvironment` is `#[doc(hidden)]`: internal helper, not public API
- Open one session per repository, not per request; share it with `&` or an `Arc`
- Always `destroy()` or use `SenzingGuard` for cleanup

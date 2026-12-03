//! Internal helper utilities for examples only
//!
//! **⚠️ INTERNAL MODULE - NOT PART OF PUBLIC API**
//!
//! This module provides internal utilities used by examples and code snippets.
//! These functions are not intended for use by SDK consumers and should not be
//! considered part of the stable public API.
//!
//! The primary utility is [`ExampleEnvironment`] which handles the complex
//! initialization process for Senzing examples, including automatic configuration
//! setup when needed.

use crate::prelude::*;
use std::path::Path;

/// Detected Senzing installation paths for building the engine init JSON.
///
/// These correspond to the `PIPELINE` section of the Senzing engine configuration:
/// <https://www.senzing.com/docs/tutorials/senzing_engine_config/>
struct SenzingPaths {
    config_path: String,
    resource_path: String,
    support_path: String,
}

/// Auto-detect Senzing installation paths based on platform.
///
/// Checks standard installation locations in priority order:
/// 1. macOS Homebrew official cask (Apple Silicon): `/opt/homebrew/opt/senzing`
/// 2. macOS Homebrew official cask (Intel): `/usr/local/opt/senzing`
/// 3. macOS Homebrew legacy unofficial tap: `.../senzing/runtime`
/// 4. Linux standard: `/opt/senzing` with `/etc/opt/senzing` for config
///
/// This matches the detection logic used by `build.rs` for library linking.
fn to_forward_slashes(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

fn detect_senzing_paths() -> SenzingPaths {
    // Priority 1: SENZING_DIR env var (set by Scoop on Windows, or manual override)
    if let Ok(senzing_dir) = std::env::var("SENZING_DIR") {
        let base = Path::new(&senzing_dir);
        if base.join("resources").exists() {
            // An install keeps data beside `er` (<base>/../data); a G2 build's dist keeps it
            // inside (<base>/data).
            let support = if base.join("data").is_dir() {
                base.join("data")
            } else {
                base.parent()
                    .map_or_else(|| base.join("../data"), |p| p.join("data"))
            };
            // Senzing config JSON requires forward slashes even on Windows
            return SenzingPaths {
                config_path: to_forward_slashes(&base.join("resources/templates")),
                resource_path: to_forward_slashes(&base.join("resources")),
                support_path: to_forward_slashes(&support),
            };
        }
    }

    // Priority 2: macOS Homebrew — official cask first, then legacy unofficial
    for homebrew_base in [
        "/opt/homebrew/opt/senzing",
        "/usr/local/opt/senzing",
        "/opt/homebrew/opt/senzing/runtime",
        "/usr/local/opt/senzing/runtime",
    ] {
        if Path::new(&format!("{homebrew_base}/er/resources")).exists() {
            return SenzingPaths {
                config_path: format!("{homebrew_base}/er/resources/templates"),
                resource_path: format!("{homebrew_base}/er/resources"),
                support_path: format!("{homebrew_base}/data"),
            };
        }
    }

    // Priority 3: Linux standard
    let config_path = if Path::new("/etc/opt/senzing").exists() {
        "/etc/opt/senzing".to_string()
    } else {
        "/opt/senzing/er/resources/templates".to_string()
    };

    SenzingPaths {
        config_path,
        resource_path: "/opt/senzing/er/resources".to_string(),
        support_path: "/opt/senzing/data".to_string(),
    }
}

/// Enhanced error reporting for examples with backtrace support
///
/// This function provides comprehensive error reporting including:
/// - The main error message
/// - The full error chain (if any)
/// - Optional backtrace when `RUST_BACKTRACE=1` is set
///
/// # Arguments
///
/// * `error` - The Senzing error to report
///
/// # Examples
///
/// ```no_run
/// use sz_rust_sdk::helpers::print_error_with_backtrace;
/// use sz_rust_sdk::error::SzError;
///
/// let error = SzError::configuration("Database not initialized");
/// print_error_with_backtrace(&error);
/// ```
pub fn print_error_with_backtrace(error: &crate::error::SzError) {
    eprintln!("Error: {error}");

    // Print the error chain
    let mut source = std::error::Error::source(error);
    let mut level = 1;
    while let Some(err) = source {
        eprintln!("  {level}: {err}");
        source = std::error::Error::source(err);
        level += 1;
    }

    // Print backtrace if requested
    if std::env::var("RUST_BACKTRACE").unwrap_or_default() != "0" {
        // Capture backtrace from the current error location
        let backtrace = std::backtrace::Backtrace::capture();
        eprintln!("\nBacktrace from FFI error detection:");
        eprintln!("{backtrace}");
    }
}

/// The settings groups that belong to a session (the repository tier); every other group is a
/// runtime group. This is the engine's own split (v5 spec §1, G2 `data/settings_tiers.yaml`),
/// used only to split a combined `SENZING_ENGINE_CONFIGURATION_JSON` document.
const SESSION_GROUPS: [&str; 6] = ["SQL", "HYBRID", "DATA_ENCRYPTION", "ER", "LDR", "STORE"];

/// Splits a combined settings document into (runtime, session) documents by group.
fn split_settings(settings: &str) -> SzResult<(String, String)> {
    let document: serde_json::Value = serde_json::from_str(settings)?;
    let groups = document
        .as_object()
        .ok_or_else(|| SzError::configuration("settings must be a JSON object"))?;
    let (mut runtime, mut session) = (serde_json::Map::new(), serde_json::Map::new());
    for (group, value) in groups {
        let target = if SESSION_GROUPS.contains(&group.to_uppercase().as_str()) {
            &mut session
        } else {
            &mut runtime
        };
        target.insert(group.clone(), value.clone());
    }
    Ok((
        serde_json::Value::Object(runtime).to_string(),
        serde_json::Value::Object(session).to_string(),
    ))
}

/// The session settings of an in-memory (`internal://`) repository named `repository`.
///
/// Each name is its own repository (the URI's path), so tests and examples can open several
/// isolated repositories in one process. When `SENZING_ENGINE_CONFIGURATION_JSON` is set, its
/// session groups are returned instead (one repository for every name).
///
/// ```
/// use sz_rust_sdk::helpers::test_repo_settings;
///
/// let settings = test_repo_settings("customers");
/// assert!(settings.contains("internal://"));
/// ```
pub fn test_repo_settings(repository: &str) -> String {
    if let Ok(config) = std::env::var("SENZING_ENGINE_CONFIGURATION_JSON")
        && let Ok((_, session)) = split_settings(&config)
    {
        return session;
    }
    serde_json::json!({ "SQL": { "CONNECTION": format!("internal://na:na@/{repository}") } })
        .to_string()
}

/// Environment setup utility for examples
///
/// `ExampleEnvironment` provides a simplified interface for initializing Senzing in examples and
/// tests: [`initialize`](Self::initialize) starts the process's environment (runtime settings
/// from the detected installation), and [`open_session`](Self::open_session) opens an in-memory
/// repository and registers a default configuration in it when it has none.
///
/// # Examples
///
/// ```no_run
/// use sz_rust_sdk::helpers::ExampleEnvironment;
/// use sz_rust_sdk::prelude::*;
///
/// let env = ExampleEnvironment::initialize("my-app")?;
/// let session = ExampleEnvironment::open_session(&env, "my-app")?;
/// let engine = session.get_engine()?;
/// // ... use the engine ...
/// ExampleEnvironment::cleanup(env)?; // closes the session too
/// # Ok::<(), sz_rust_sdk::error::SzError>(())
/// ```
///
/// ## RAII guard
///
/// ```no_run
/// use sz_rust_sdk::helpers::ExampleEnvironment;
/// use sz_rust_sdk::prelude::*;
///
/// let env = SenzingGuard::from_env(ExampleEnvironment::initialize("my-app")?);
/// let session = ExampleEnvironment::open_session(&env, "my-app")?;
/// // Cleanup (environment destroy, which closes the session) happens when `env` drops
/// # Ok::<(), sz_rust_sdk::error::SzError>(())
/// ```
pub struct ExampleEnvironment;

impl ExampleEnvironment {
    /// Destroys the environment, which closes every session opened from it.
    ///
    /// ```no_run
    /// # use sz_rust_sdk::helpers::ExampleEnvironment;
    /// # use sz_rust_sdk::prelude::*;
    /// let env = ExampleEnvironment::initialize("doctest_cleanup")?;
    /// // ... use env ...
    /// ExampleEnvironment::cleanup(env)?;
    /// # Ok::<(), SzError>(())
    /// ```
    pub fn cleanup(env: std::sync::Arc<SzEnvironmentCore>) -> SzResult<()> {
        env.destroy()
    }

    /// Returns the process's environment, initializing it with the runtime settings of the
    /// detected Senzing installation (or the runtime groups of
    /// `SENZING_ENGINE_CONFIGURATION_JSON`).
    ///
    /// # Errors
    ///
    /// Returns `SzError` if the native environment cannot be initialized.
    pub fn initialize(instance_name: &str) -> SzResult<std::sync::Arc<SzEnvironmentCore>> {
        Self::initialize_with_logging(instance_name, false)
    }

    /// As [`initialize`](Self::initialize), with verbose native logging.
    pub fn initialize_verbose(instance_name: &str) -> SzResult<std::sync::Arc<SzEnvironmentCore>> {
        Self::initialize_with_logging(instance_name, true)
    }

    fn initialize_with_logging(
        instance_name: &str,
        verbose: bool,
    ) -> SzResult<std::sync::Arc<SzEnvironmentCore>> {
        let settings = Self::runtime_settings()?;
        SzEnvironmentCore::get_instance(instance_name, &settings, verbose)
    }

    /// The runtime settings [`initialize`](Self::initialize) uses:
    /// `SENZING_ENGINE_CONFIGURATION_JSON`'s runtime groups when set, otherwise the detected
    /// installation's `PIPELINE` paths. A test that needs another runtime setting (such as
    /// `PIPELINE.SESSION_CLOSE_TIMEOUT_MS`) adds it to these.
    ///
    /// # Errors
    ///
    /// Returns `SzError` if `SENZING_ENGINE_CONFIGURATION_JSON` is set but unusable.
    pub fn runtime_settings() -> SzResult<String> {
        if let Ok(config) = std::env::var("SENZING_ENGINE_CONFIGURATION_JSON") {
            if !config.contains("CONNECTION") {
                return Err(SzError::configuration(
                    "SENZING_ENGINE_CONFIGURATION_JSON is set but missing SQL.CONNECTION",
                ));
            }
            return split_settings(&config).map(|(runtime, _)| runtime);
        }

        let paths = detect_senzing_paths();
        Ok(serde_json::json!({
            "PIPELINE": {
                "CONFIGPATH": paths.config_path,
                "RESOURCEPATH": paths.resource_path,
                "SUPPORTPATH": paths.support_path,
            }
        })
        .to_string())
    }

    /// Opens a session named `repository` on the in-memory repository of that name
    /// ([`test_repo_settings`]); when the repository has no default configuration, registers the
    /// template configuration as its default and activates it.
    pub fn open_session(env: &SzEnvironmentCore, repository: &str) -> SzResult<SzSessionCore> {
        Self::open_session_with_data_sources(env, repository, &[])
    }

    /// As [`open_session`](Self::open_session); a configuration registered here also has
    /// `data_sources`.
    pub fn open_session_with_data_sources(
        env: &SzEnvironmentCore,
        repository: &str,
        data_sources: &[&str],
    ) -> SzResult<SzSessionCore> {
        let session = env
            .session_builder()
            .name(repository)
            .settings(&test_repo_settings(repository))
            .open()?;
        let config_mgr = session.get_config_manager()?;
        if config_mgr.get_default_config_id()? == 0 {
            let config = env.create_config()?;
            for code in data_sources {
                config.register_data_source(code)?;
            }
            let config_id =
                config_mgr.register_config(&config.export()?, Some("Default configuration"))?;
            config_mgr.set_default_config_id(config_id)?;
            session.reinitialize(config_id)?;
        }
        Ok(session)
    }
}

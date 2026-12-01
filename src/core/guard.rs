//! RAII guard for automatic Senzing environment cleanup
//!
//! This module provides [`SenzingGuard`], an RAII wrapper around
//! `Arc<SzEnvironmentCore>` that automatically cleans up native Senzing
//! resources when dropped.

use crate::error::SzResult;
use std::sync::Arc;

/// RAII guard for automatic Senzing environment cleanup.
///
/// `SenzingGuard` wraps an `Arc<SzEnvironmentCore>` and ensures that native
/// Senzing resources are properly released when the guard goes out of scope.
/// This provides idiomatic Rust resource management without requiring explicit
/// `destroy()` calls.
///
/// # Lifecycle
///
/// 1. **Creation**: Initializes or obtains the Senzing environment
/// 2. **Usage**: Access the environment via `Deref` or `env()` method
/// 3. **Destruction**: When dropped, destroys the environment, which closes
///    every session opened from it (whoever else still holds the `Arc`)
///
/// # Example
///
/// ```no_run
/// # use sz_rust_sdk::helpers::ExampleEnvironment;
/// use sz_rust_sdk::prelude::*;
///
/// # let env = ExampleEnvironment::initialize("doctest_guard_struct")?;
/// # let session = ExampleEnvironment::open_session(&env, "doctest_guard_struct")?;
/// // Guard automatically manages the lifecycle
/// let guard = SenzingGuard::from_env(env);
///
/// // Access environment and components
/// let session = ExampleEnvironment::open_session(&guard, "doctest_guard_struct")?;
/// let engine = session.get_engine()?;
/// let product = guard.get_product()?;
///
/// // Add records
/// engine.add_record("TEST", "GUARD_1", r#"{"NAME_FULL": "John"}"#, None)?;
///
/// // Resources released automatically when guard drops
/// # Ok::<(), SzError>(())
/// ```
///
/// # Thread Safety
///
/// `SenzingGuard` is thread-safe (`Send + Sync`) because it wraps an
/// `Arc<SzEnvironmentCore>`. The underlying environment can be safely
/// shared across threads.
///
/// # Comparison with Manual `destroy()`
///
/// | Aspect | `SenzingGuard` | Manual `destroy()` |
/// |--------|----------------|-------------------|
/// | Resource release | Automatic on drop | Explicit call required |
/// | Error handling | Reported on stderr | Returns `SzResult` |
/// | Other `Arc` holders | Destroyed regardless | Destroyed regardless |
///
/// # Drop Behavior
///
/// `Drop` cannot return an error, so a failed destroy (a call still in flight at the deadline,
/// or a drop from inside a log callback) is reported on stderr. Use
/// [`try_cleanup`](Self::try_cleanup) to handle it.
pub struct SenzingGuard {
    env: Option<Arc<super::SzEnvironmentCore>>,
}

impl SenzingGuard {
    /// Creates a new `SenzingGuard` with the specified configuration.
    ///
    /// This initializes the Senzing environment singleton or returns the
    /// existing instance if one already exists with compatible parameters.
    ///
    /// # Arguments
    ///
    /// * `module_name` - Name for logging purposes
    /// * `ini_params` - JSON string with Senzing configuration
    /// * `verbose_logging` - Enable verbose logging
    ///
    /// # Example
    ///
    /// ```no_run
    /// # use sz_rust_sdk::helpers::ExampleEnvironment;
    /// use sz_rust_sdk::prelude::*;
    ///
    /// # let env = ExampleEnvironment::initialize("doctest_guard_new")?;
    /// # let session = ExampleEnvironment::open_session(&env, "doctest_guard_new")?;
    /// // SenzingGuard::new(name, settings, verbose) initializes directly.
    /// // Here we use from_env with a pre-initialized environment:
    /// let guard = SenzingGuard::from_env(env);
    /// let product = guard.get_product()?;
    /// # Ok::<(), SzError>(())
    /// ```
    pub fn new(module_name: &str, ini_params: &str, verbose_logging: bool) -> SzResult<Self> {
        let env = super::SzEnvironmentCore::get_instance(module_name, ini_params, verbose_logging)?;
        Ok(Self { env: Some(env) })
    }

    /// Creates a guard from an existing environment instance.
    ///
    /// Use this when you already have an `Arc<SzEnvironmentCore>` and want
    /// to transfer ownership to a guard for automatic cleanup.
    ///
    /// # Example
    ///
    /// ```no_run
    /// # use sz_rust_sdk::helpers::ExampleEnvironment;
    /// use sz_rust_sdk::prelude::*;
    ///
    /// # let env = ExampleEnvironment::initialize("doctest_guard_from_env")?;
    /// # let session = ExampleEnvironment::open_session(&env, "doctest_guard_from_env")?;
    /// let guard = SenzingGuard::from_env(env);
    /// // guard now owns the Arc and will clean up on drop
    /// let product = guard.get_product()?;
    /// # Ok::<(), SzError>(())
    /// ```
    pub fn from_env(env: Arc<super::SzEnvironmentCore>) -> Self {
        Self { env: Some(env) }
    }

    /// Gets a reference to the inner environment.
    ///
    /// # Panics
    ///
    /// Panics if the guard has already been consumed via `into_inner()`.
    pub fn env(&self) -> &Arc<super::SzEnvironmentCore> {
        self.env.as_ref().expect("SenzingGuard already consumed")
    }

    /// Consumes the guard and returns the inner `Arc<SzEnvironmentCore>`.
    ///
    /// After calling this, the guard will NOT perform automatic cleanup.
    /// You become responsible for calling `destroy()` on the returned Arc.
    ///
    /// # Example
    ///
    /// ```no_run
    /// # use sz_rust_sdk::helpers::ExampleEnvironment;
    /// use sz_rust_sdk::prelude::*;
    ///
    /// # let env = ExampleEnvironment::initialize("doctest_guard_into_inner")?;
    /// # let session = ExampleEnvironment::open_session(&env, "doctest_guard_into_inner")?;
    /// let guard = SenzingGuard::from_env(env);
    /// let env = guard.into_inner();
    /// // Manual cleanup required after into_inner()
    /// env.destroy()?;
    /// # Ok::<(), SzError>(())
    /// ```
    pub fn into_inner(mut self) -> Arc<super::SzEnvironmentCore> {
        self.env.take().expect("SenzingGuard already consumed")
    }

    /// Attempts cleanup without panicking.
    ///
    /// Returns an error if cleanup fails, allowing graceful error handling.
    /// After calling this, the guard is consumed and Drop will be a no-op.
    ///
    /// # Example
    ///
    /// ```no_run
    /// # use sz_rust_sdk::helpers::ExampleEnvironment;
    /// use sz_rust_sdk::prelude::*;
    ///
    /// # let env = ExampleEnvironment::initialize("doctest_guard_try_cleanup")?;
    /// # let session = ExampleEnvironment::open_session(&env, "doctest_guard_try_cleanup")?;
    /// let guard = SenzingGuard::from_env(env);
    /// // ... use guard ...
    /// if let Err(e) = guard.try_cleanup() {
    ///     eprintln!("Cleanup failed: {}", e);
    /// }
    /// # Ok::<(), SzError>(())
    /// ```
    pub fn try_cleanup(mut self) -> SzResult<()> {
        if let Some(env) = self.env.take() {
            env.destroy()
        } else {
            Ok(())
        }
    }
}

// Allow direct access to SzEnvironment trait methods via Deref
impl std::ops::Deref for SenzingGuard {
    type Target = Arc<super::SzEnvironmentCore>;

    fn deref(&self) -> &Self::Target {
        self.env()
    }
}

// Implement Drop to automatically clean up resources
impl Drop for SenzingGuard {
    fn drop(&mut self) {
        if let Some(env) = self.env.take()
            && let Err(e) = env.destroy()
        {
            eprintln!("SenzingGuard: cleanup warning: {e}");
        }
    }
}

// Thread safety: SenzingGuard is safe to send/share because it only contains Arc
unsafe impl Send for SenzingGuard {}
unsafe impl Sync for SenzingGuard {}

#[cfg(test)]
mod tests {
    use super::*;

    // Note: Full integration tests require Senzing to be installed.
    // These are compile-time checks only.

    fn _assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn senzing_guard_is_send_sync() {
        _assert_send_sync::<SenzingGuard>();
    }
}

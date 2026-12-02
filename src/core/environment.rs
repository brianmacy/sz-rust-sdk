//! Core implementation of SzEnvironment trait: the v5 process tier.
//!
//! One environment per process. `get_instance` (or the builder) runs `SzEnvironment_init`
//! eagerly, once, with the RUNTIME settings; repositories are opened as sessions
//! ([`SzEnvironment::session_builder`]).

use crate::{
    error::{SzComponent, SzError, SzResult},
    ffi::helpers::{check_rc, str_to_c_string},
    traits::*,
};
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

/// Locks a mutex, recovering the data if a panicking thread poisoned it.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The runtime settings' identity: the parsed JSON document, so key order and whitespace do not
/// make two equal settings documents differ. A document that does not parse is compared as text
/// (native init then reports it).
#[derive(Debug, Clone, PartialEq)]
enum RuntimeFingerprint {
    Json(serde_json::Value),
    Text(String),
}

impl RuntimeFingerprint {
    fn of(settings: &str) -> Self {
        serde_json::from_str(settings)
            .map(Self::Json)
            .unwrap_or_else(|_| Self::Text(settings.to_string()))
    }
}

/// Core implementation of the SzEnvironment trait: the process tier of v5.
///
/// `SzEnvironmentCore` initializes the runtime once per process (support and config paths,
/// plugins, models, license, logging) and opens one [`SzSession`] per repository. It is a
/// process singleton: [`get_instance`](Self::get_instance) returns the active instance, or
/// initializes the native environment and stores the instance only on success.
///
/// # Complete Lifecycle Example
///
/// ```no_run
/// # use sz_rust_sdk::helpers::{ExampleEnvironment, test_repo_settings};
/// use sz_rust_sdk::prelude::*;
///
/// # let env = ExampleEnvironment::initialize("doctest_lifecycle")?;
/// let product = env.get_product()?;
/// println!("Senzing version: {}", product.get_version()?);
///
/// let session = env
///     .session_builder()
///     .name("customers")
///     .settings(&test_repo_settings("customers"))
///     .open()?;
/// // ... session.get_engine()?, session.get_config_manager()? ...
///
/// env.destroy()?; // closes every open session, whoever still holds the Arc
/// # Ok::<(), SzError>(())
/// ```
///
/// # Thread Safety
///
/// `SzEnvironmentCore` is `Send + Sync`; share the `Arc` across threads. Sessions are `Send +
/// Sync` too, and an engine per thread is the usual pattern:
///
/// ```
/// # use sz_rust_sdk::helpers::ExampleEnvironment;
/// use sz_rust_sdk::prelude::*;
///
/// # let env = ExampleEnvironment::initialize("doctest_thread_safety")?;
/// let session = ExampleEnvironment::open_session(&env, "doctest_thread_safety")?;
/// let names = ["Robert Smith", "Maria Garcia", "Wei Chen", "Aisha Khan"];
/// std::thread::scope(|scope| {
///     for (i, name) in names.into_iter().enumerate() {
///         let session = &session;
///         scope.spawn(move || {
///             let engine = session.get_engine()?;
///             engine.add_record("TEST", &format!("THREAD_{i}"),
///                 &format!(r#"{{"NAME_FULL": "{name}"}}"#), None)
///         });
///     }
/// });
/// # Ok::<(), SzError>(())
/// ```
pub struct SzEnvironmentCore {
    is_destroyed: AtomicBool,
    /// True when this instance ran `SzEnvironment_init` (the singleton); a plain
    /// [`new`](Self::new) instance never touches the native environment.
    owns_native: bool,
    module_name: String,
    ini_params: String,
    fingerprint: RuntimeFingerprint,
    verbose_logging: bool,
}

/// Builder for the [`SzEnvironmentCore`] singleton (the runtime tier).
///
/// Mirrors `SzCoreEnvironment.newBuilder()` in the Java and C# SDKs. The settings are the
/// RUNTIME groups (`PIPELINE`, `FEATURES`, `DATA`, `ANS`, `THRESHOLDS`, `LOGGING`,
/// `DEBUG_LOGGING`); a session group here is an error naming it (SENZ9810). A config ID belongs
/// to a session: see [`SzSessionBuilder::config_id`](crate::SzSessionBuilder::config_id).
///
/// ```
/// # use sz_rust_sdk::helpers::ExampleEnvironment;
/// use sz_rust_sdk::prelude::*;
///
/// # let env = ExampleEnvironment::initialize("doctest_builder")?;
/// # let session = ExampleEnvironment::open_session(&env, "doctest_builder")?;
/// # let settings = env.get_ini_params().to_string();
/// let env = SzEnvironmentCore::builder()
///     .module_name("my-app")
///     .settings(&settings)
///     .build()?;
/// assert!(!env.is_destroyed());
/// # Ok::<(), SzError>(())
/// ```
#[derive(Debug, Clone)]
pub struct SzEnvironmentCoreBuilder {
    module_name: String,
    settings: String,
    verbose_logging: bool,
}

impl Default for SzEnvironmentCoreBuilder {
    fn default() -> Self {
        Self {
            module_name: "SzRustSDK".to_string(),
            settings: "{}".to_string(),
            verbose_logging: false,
        }
    }
}

impl SzEnvironmentCoreBuilder {
    /// Sets the module (instance) name used in native logs.
    pub fn module_name(mut self, module_name: impl Into<String>) -> Self {
        self.module_name = module_name.into();
        self
    }

    /// Sets the runtime settings JSON (the `ini_params` of [`SzEnvironmentCore::get_instance`]).
    pub fn settings(mut self, settings: impl Into<String>) -> Self {
        self.settings = settings.into();
        self
    }

    /// Enables or disables verbose native logging.
    pub fn verbose_logging(mut self, verbose_logging: bool) -> Self {
        self.verbose_logging = verbose_logging;
        self
    }

    /// Returns the singleton environment, initializing it if none is active.
    ///
    /// # Errors
    ///
    /// `SzError::Configuration` if an environment is already active with other runtime settings
    /// or verbose logging; the native init error (e.g. SENZ9814: other runtime settings than the
    /// process first initialized with) when initializing fails.
    pub fn build(self) -> SzResult<Arc<SzEnvironmentCore>> {
        SzEnvironmentCore::get_or_create(&self.module_name, &self.settings, self.verbose_logging)
    }
}

// Singleton storage for the global SzEnvironmentCore instance
// Using ManuallyDrop to prevent static destructor from running at exit,
// which avoids conflicts with Senzing's internal static mutex destruction order
static GLOBAL_ENVIRONMENT: OnceLock<ManuallyDrop<Mutex<Option<Arc<SzEnvironmentCore>>>>> =
    OnceLock::new();

fn global() -> &'static Mutex<Option<Arc<SzEnvironmentCore>>> {
    GLOBAL_ENVIRONMENT.get_or_init(|| ManuallyDrop::new(Mutex::new(None)))
}

thread_local! {
    /// This thread is inside `SzEnvironment_init` or `SzEnvironment_destroy` (holding the singleton
    /// lock). Native logs on this thread there, so a log callback can re-enter the lifecycle.
    static IN_LIFECYCLE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Marks this thread as inside a native environment init or destroy, for its lifetime.
struct LifecycleScope;

impl LifecycleScope {
    fn enter() -> Self {
        IN_LIFECYCLE.with(|flag| flag.set(true));
        Self
    }
}

impl Drop for LifecycleScope {
    fn drop(&mut self) {
        IN_LIFECYCLE.with(|flag| flag.set(false));
    }
}

/// Refuses a lifecycle call made from a log callback while this thread runs a native environment
/// init or destroy: the singleton lock is held by this same thread, so waiting would never end.
/// Native refuses the same re-entry with SENZ9820 (R71); the SDK must answer before its own lock.
fn refuse_lifecycle_reentry(operation: &str) -> SzResult<()> {
    if IN_LIFECYCLE.with(std::cell::Cell::get) {
        return Err(SzError::CloseInCall(crate::error::ErrorContext::with_code(
            format!(
                "{operation} from inside the environment init or destroy running on this thread \
                 (a log callback): refused instead of waiting on it"
            ),
            9820,
            SzComponent::Environment,
        )));
    }
    Ok(())
}

impl SzEnvironmentCore {
    /// Creates a plain, non-singleton environment value WITHOUT initializing the native
    /// environment.
    ///
    /// Only [`get_logging`](SzEnvironment::get_logging), [`get_product`](SzEnvironment::get_product)
    /// and the config constructors are useful on it; its session builder refuses to open sessions
    /// (its [`destroy`](Self::destroy) never touches the native environment, so it could not close
    /// them). Use [`get_instance`](Self::get_instance) or [`builder`](Self::builder) for a working
    /// one.
    ///
    /// # Arguments
    ///
    /// * `module_name` - Name of the module for logging purposes
    /// * `ini_params` - JSON string containing the runtime settings
    /// * `verbose_logging` - Whether to enable verbose logging
    pub fn new(module_name: &str, ini_params: &str, verbose_logging: bool) -> SzResult<Self> {
        Ok(Self::with_params(
            module_name,
            ini_params,
            verbose_logging,
            false,
        ))
    }

    fn with_params(
        module_name: &str,
        ini_params: &str,
        verbose_logging: bool,
        owns_native: bool,
    ) -> Self {
        Self {
            is_destroyed: AtomicBool::new(false),
            owns_native,
            module_name: module_name.to_string(),
            ini_params: ini_params.to_string(),
            fingerprint: RuntimeFingerprint::of(ini_params),
            verbose_logging,
        }
    }

    /// Returns a builder for the singleton environment. See [`SzEnvironmentCoreBuilder`].
    pub fn builder() -> SzEnvironmentCoreBuilder {
        SzEnvironmentCoreBuilder::default()
    }

    /// Creates a plain environment value with default parameters (see [`new`](Self::new)).
    pub fn new_default() -> SzResult<Self> {
        Self::new("SzRustSDK", "{}", false)
    }

    /// Gets or creates the global singleton SzEnvironmentCore instance.
    ///
    /// The first call initializes the native environment (`SzEnvironment_init`) with the runtime
    /// settings, eagerly: an invalid setting fails here, and nothing is stored. Later calls with
    /// the same runtime settings (compared as JSON documents, not text) return the same instance.
    /// After [`destroy`](Self::destroy) the next call initializes again; the native runtime is
    /// fixed for the life of the process, so it must present the same runtime settings
    /// (SENZ9814 otherwise).
    ///
    /// # Arguments
    ///
    /// * `module_name` - Name of the module for logging purposes
    /// * `ini_params` - JSON string containing the runtime settings
    /// * `verbose_logging` - Whether to enable verbose logging
    ///
    /// # Arc Reference Count Behavior
    ///
    /// The returned `Arc<SzEnvironmentCore>` has `strong_count() >= 2`: one reference is the
    /// singleton storage, the rest are callers'. `destroy` does not depend on the count.
    ///
    /// ```
    /// # use sz_rust_sdk::helpers::ExampleEnvironment;
    /// use sz_rust_sdk::prelude::*;
    /// use std::sync::Arc;
    ///
    /// # let env = ExampleEnvironment::initialize("doctest_get_instance_arc")?;
    /// # let session = ExampleEnvironment::open_session(&env, "doctest_get_instance_arc")?;
    /// let env2 = SzEnvironmentCore::get_existing_instance()?;
    /// assert!(Arc::ptr_eq(&env, &env2)); // Same instance
    /// # Ok::<(), SzError>(())
    /// ```
    pub fn get_instance(
        module_name: &str,
        ini_params: &str,
        verbose_logging: bool,
    ) -> SzResult<Arc<Self>> {
        Self::get_or_create(module_name, ini_params, verbose_logging)
    }

    /// Returns the active singleton, or initializes the native environment and stores a new one
    /// only on success.
    fn get_or_create(
        module_name: &str,
        ini_params: &str,
        verbose_logging: bool,
    ) -> SzResult<Arc<Self>> {
        refuse_lifecycle_reentry("SzEnvironmentCore::get_instance")?;
        let mut env_guard = lock(global());

        if let Some(existing_env) = env_guard.as_ref()
            && !existing_env.is_destroyed()
        {
            // The module name only names the process in logs, so it may differ.
            if existing_env.fingerprint != RuntimeFingerprint::of(ini_params)
                || existing_env.verbose_logging != verbose_logging
            {
                return Err(SzError::configuration(
                    "Cannot change the runtime settings or verbose logging of the active \
                     SzEnvironmentCore: the native runtime keeps the settings it was first \
                     initialized with for the life of the process (SENZ9814 after a destroy)",
                ));
            }
            return Ok(existing_env.clone());
        }

        let env = Self::with_params(module_name, ini_params, verbose_logging, true);
        let module = str_to_c_string(module_name)?;
        let settings = str_to_c_string(ini_params)?;
        let _lifecycle = LifecycleScope::enter();
        // SAFETY: NUL-terminated strings alive for the call.
        let return_code = unsafe {
            crate::ffi::SzEnvironment_init(
                module.as_ptr(),
                settings.as_ptr(),
                i64::from(verbose_logging),
            )
        };
        check_rc(return_code, SzComponent::Environment)?;
        let env = Arc::new(env);
        *env_guard = Some(env.clone());
        Ok(env)
    }

    /// Gets the existing global singleton SzEnvironmentCore instance.
    ///
    /// # Errors
    ///
    /// `SzError::Unrecoverable` when none was created yet, or it was destroyed.
    pub fn get_existing_instance() -> SzResult<Arc<Self>> {
        refuse_lifecycle_reentry("SzEnvironmentCore::get_existing_instance")?;
        match lock(global()).as_ref() {
            Some(existing_env) if existing_env.is_destroyed() => Err(SzError::unrecoverable(
                "SzEnvironmentCore instance has been destroyed",
            )),
            Some(existing_env) => Ok(existing_env.clone()),
            None => Err(SzError::unrecoverable(
                "No SzEnvironmentCore instance has been created yet. Call get_instance() first.",
            )),
        }
    }

    /// Gets the global singleton instance if it exists (it may be destroyed). `None` from a log
    /// callback while this thread runs the environment's init or destroy.
    pub fn try_get_instance() -> Option<Arc<Self>> {
        refuse_lifecycle_reentry("SzEnvironmentCore::try_get_instance").ok()?;
        GLOBAL_ENVIRONMENT.get()?.lock().ok()?.as_ref().cloned()
    }

    /// Destroys the environment: closes every open session, ends every config handle, then ends
    /// the runtime tier (`SzEnvironment_destroy`).
    ///
    /// It runs whatever the `Arc` strong count: other holders keep a destroyed environment, and
    /// every session, engine, config manager and diagnostic obtained before then fails with
    /// [`SzError::SessionClosed`]. Nothing derived keeps the environment alive. A second destroy
    /// does nothing and returns `Ok`.
    ///
    /// ```no_run
    /// # use sz_rust_sdk::helpers::ExampleEnvironment;
    /// use sz_rust_sdk::prelude::*;
    ///
    /// # let env = ExampleEnvironment::initialize("doctest_destroy_basic")?;
    /// # let session = ExampleEnvironment::open_session(&env, "doctest_destroy_basic")?;
    /// let clone = env.clone();
    /// env.destroy()?;
    /// assert!(clone.is_destroyed());
    /// # Ok::<(), SzError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// - SENZ9832 ([`SzError::Retryable`]) when a call was still in flight at the deadline
    ///   (destroy again).
    /// - [`SzError::CloseInCall`] from inside a call on a session, or from a log callback during
    ///   the environment's init or destroy on this thread: refused at once, never a wait.
    ///
    /// The environment is not marked destroyed then.
    pub fn destroy(&self) -> SzResult<()> {
        // A log callback on the thread already running this init or destroy: refuse before the
        // singleton lock that thread holds.
        refuse_lifecycle_reentry("SzEnvironmentCore::destroy")?;
        // Hold the singleton lock across the native destroy and the flag, so `get_instance` can
        // never hand out this environment after its native side is gone (and two destroys cannot
        // both reach native).
        let mut env_guard = lock(global());
        if self.is_destroyed() {
            return Ok(());
        }
        if self.owns_native {
            let _lifecycle = LifecycleScope::enter();
            // SAFETY: plain call; force-closes every open session.
            let return_code = unsafe { crate::ffi::SzEnvironment_destroy() };
            check_rc(return_code, SzComponent::Environment)?;
        }
        self.is_destroyed.store(true, Ordering::Release);
        if env_guard
            .as_ref()
            .is_some_and(|stored| std::ptr::eq(Arc::as_ptr(stored), self))
        {
            env_guard.take();
        }
        Ok(())
    }

    /// Get the runtime settings used by this environment
    pub fn get_ini_params(&self) -> &str {
        &self.ini_params
    }

    /// Get the verbose logging setting used by this environment
    pub fn get_verbose_logging(&self) -> bool {
        self.verbose_logging
    }

    /// Get the module name used by this environment
    pub fn get_module_name(&self) -> &str {
        &self.module_name
    }

    fn ensure_not_destroyed(&self) -> SzResult<()> {
        if self.is_destroyed() {
            return Err(SzError::environment_destroyed(
                "Environment has been destroyed",
            ));
        }
        Ok(())
    }
}

impl SzEnvironment for SzEnvironmentCore {
    fn is_destroyed(&self) -> bool {
        self.is_destroyed.load(Ordering::Acquire)
    }

    fn get_logging(&self) -> SzResult<Box<dyn crate::traits::SzLogging>> {
        // No destroyed check: logging is process-global native state that needs no native init.
        Ok(Box::new(crate::core::logging::SzLoggingCore))
    }

    fn get_product(&self) -> SzResult<Box<dyn SzProduct>> {
        self.ensure_not_destroyed()?;
        Ok(Box::new(super::product::SzProductCore))
    }

    fn session_builder(&self) -> super::SzSessionBuilder<'_> {
        super::SzSessionBuilder::new(self, self.owns_native)
    }

    fn create_config(&self) -> SzResult<Box<dyn SzConfig>> {
        self.ensure_not_destroyed()?;
        Ok(Box::new(super::config::SzConfigCore::create()?))
    }

    fn create_config_from_definition(
        &self,
        config_definition: &str,
    ) -> SzResult<Box<dyn SzConfig>> {
        self.ensure_not_destroyed()?;
        Ok(Box::new(super::config::SzConfigCore::load(
            config_definition,
        )?))
    }
}

/// Dropping the last reference does not destroy the native environment: the singleton storage
/// holds one, and destroy is explicit ([`SzEnvironmentCore::destroy`]) or RAII through
/// [`SenzingGuard`](super::SenzingGuard).
impl Drop for SzEnvironmentCore {
    fn drop(&mut self) {
        self.is_destroyed.store(true, Ordering::Release);
    }
}

#[cfg(test)]
mod logging_tests {
    use super::*;

    #[test]
    fn test_get_logging_needs_no_native_init() {
        let env = SzEnvironmentCore::new("logging-unit", "{}", false).unwrap();
        assert!(env.get_logging().is_ok());
        assert!(!env.owns_native, "get_logging must not init");
    }

    #[test]
    fn test_get_logging_on_destroyed_environment() {
        let env = SzEnvironmentCore::new("logging-unit", "{}", false).unwrap();
        env.is_destroyed.store(true, Ordering::Relaxed);
        // Unlike the component getters: logging works after destroy.
        assert!(env.get_product().is_err(), "component getters refuse");
        assert!(env.get_logging().is_ok(), "get_logging works after destroy");
    }
}

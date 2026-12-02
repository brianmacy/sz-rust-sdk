//! v5 sessions: one [`SzSessionCore`] per repository, opened from the process's environment.
//!
//! Ownership rule (spec §5): the session owns everything derived from it, and nothing derived
//! keeps it alive. Engines, config managers and diagnostics hold only a [`SessionRef`] (the `u64`
//! session handle plus the name, for errors): no `Arc`, no `Weak`. When the session closes, every
//! native call through a derived object fails with [`SzError::SessionClosed`]; the native layer
//! validates the handle's {slot, generation} on every call, so a dead handle never reaches another
//! session.

use crate::error::{SzComponent, SzError, SzResult};
use crate::ffi::helpers::{check_rc, last_error, str_to_c_string};
use crate::traits::{SzConfigManager, SzDiagnostic, SzEngine, SzEnvironment, SzSession};
use crate::types::ConfigId;
use std::mem::ManuallyDrop;
use std::sync::Arc;

/// The native session handle and the session's name, as every derived object holds them.
#[derive(Debug, Clone)]
pub(crate) struct SessionRef {
    pub(crate) handle: u64,
    pub(crate) name: Arc<str>,
}

impl SessionRef {
    /// `Ok` for a zero return code; otherwise the last native exception, naming the session.
    pub(crate) fn check(&self, return_code: i64, component: SzComponent) -> SzResult<()> {
        check_rc(return_code, component).map_err(|e| e.in_session(&self.name))
    }

    /// Takes a string result of a call on this session.
    pub(crate) fn string(
        &self,
        result: crate::ffi::SzStringResult,
        component: SzComponent,
    ) -> SzResult<String> {
        crate::ffi::helpers::take_string(result, component).map_err(|e| e.in_session(&self.name))
    }

    /// Takes an integer result of a call on this session.
    pub(crate) fn int(
        &self,
        result: crate::ffi::SzInt64Result,
        component: SzComponent,
    ) -> SzResult<i64> {
        crate::ffi::helpers::take_i64(result, component).map_err(|e| e.in_session(&self.name))
    }

    /// Takes a handle result of a call on this session.
    pub(crate) fn handle_result(
        &self,
        result: crate::ffi::SzHandleResult,
        component: SzComponent,
    ) -> SzResult<u64> {
        crate::ffi::helpers::take_handle(result, component).map_err(|e| e.in_session(&self.name))
    }
}

/// A session: one repository, open in the process's environment.
///
/// Obtained from [`SzEnvironment::session_builder`]. It is an owned value (`Send + Sync`): share it
/// with `&` or wrap it in an `Arc` as the application chooses. Dropping it closes the session at
/// once, even while engines or config managers from it are still held; they then fail with
/// [`SzError::SessionClosed`]. Use [`close`](Self::close) to see the native close result.
///
/// Open one session per repository, not per request: opening costs datastore connections and a
/// config load.
///
/// ```no_run
/// # use sz_rust_sdk::helpers::{ExampleEnvironment, test_repo_settings};
/// use sz_rust_sdk::prelude::*;
///
/// # let env = ExampleEnvironment::initialize("doctest_session")?;
/// # let session = ExampleEnvironment::open_session(&env, "doctest_session")?;
/// let session = env
///     .session_builder()
///     .name("customers")
///     .settings(&test_repo_settings("customers"))
///     .open()?;
/// let engine = session.get_engine()?;
/// engine.add_record("TEST", "1", r#"{"NAME_FULL": "Robert Smith"}"#, None)?;
/// session.close()?; // or drop(session)
/// # Ok::<(), SzError>(())
/// ```
#[derive(Debug)]
pub struct SzSessionCore {
    session: SessionRef,
}

impl SzSessionCore {
    /// Closes the session and returns the native result.
    ///
    /// The native close refuses new calls, drains the calls in flight (bounded by
    /// `PIPELINE.SESSION_CLOSE_TIMEOUT_MS`), then frees the session's processors, exports and
    /// connections. Every object derived from the session then fails with `SessionClosed`.
    ///
    /// # Errors
    ///
    /// - [`SzError::CloseInCall`] from inside a call on this session (such as a log callback): the
    ///   session closes when that call exits.
    /// - [`SzError::SessionFaulted`] when a call was still in flight at the timeout (SENZ9833):
    ///   the session stays faulted and keeps its slot.
    /// - [`SzError::SessionClosed`] when the session was already closed, e.g. by the environment's
    ///   destroy.
    pub fn close(self) -> SzResult<()> {
        // Drop must not close a second time.
        let this = ManuallyDrop::new(self);
        // SAFETY: plain value call; a stale handle fails cleanly with SENZ9818.
        let return_code = unsafe { crate::ffi::SzSession_close(this.session.handle) };
        this.session.check(return_code, SzComponent::Session)
    }

    /// Resets the session's workload statistics (see [`SzEngine::get_stats`]).
    pub fn reset_stats(&self) -> SzResult<()> {
        // SAFETY: plain value call.
        let return_code = unsafe { crate::ffi::SzSession_resetStats(self.session.handle) };
        self.session.check(return_code, SzComponent::Session)
    }
}

/// Drop = close.
///
/// `Drop` cannot return an error, so:
/// - SENZ9820 (close in call: the drop ran inside a call on this session, e.g. a log callback)
///   needs nothing more: the engine completes the deferred close when the call exits, so `Drop`
///   does not close again. It is silent (a documented, normal path).
/// - SENZ9818 (already closed, e.g. by the environment's destroy or a completed deferred close)
///   counts as success.
/// - Anything else (a close timeout leaves the session faulted) is reported on stderr.
impl Drop for SzSessionCore {
    fn drop(&mut self) {
        // SAFETY: plain value call; a stale handle fails cleanly with SENZ9818.
        if unsafe { crate::ffi::SzSession_close(self.session.handle) } == 0 {
            return;
        }
        let error = last_error(SzComponent::Session).in_session(&self.session.name);
        match error {
            // Already closed; or deferred by native to the end of the call in flight.
            SzError::SessionClosed(_) | SzError::CloseInCall(_) => {}
            other => eprintln!("SzSessionCore drop: close failed: {other}"),
        }
    }
}

impl SzSession for SzSessionCore {
    fn name(&self) -> &str {
        &self.session.name
    }

    fn get_engine(&self) -> SzResult<Box<dyn SzEngine>> {
        Ok(Box::new(super::engine::SzEngineCore::new(
            self.session.clone(),
        )))
    }

    fn get_config_manager(&self) -> SzResult<Box<dyn SzConfigManager>> {
        Ok(Box::new(super::config_manager::SzConfigManagerCore::new(
            self.session.clone(),
        )))
    }

    fn get_diagnostic(&self) -> SzResult<Box<dyn SzDiagnostic>> {
        Ok(Box::new(super::diagnostic::SzDiagnosticCore::new(
            self.session.clone(),
        )))
    }

    fn get_active_config_id(&self) -> SzResult<ConfigId> {
        let mut config_id: i64 = 0;
        // SAFETY: the out-parameter is a live i64.
        let return_code =
            unsafe { crate::ffi::SzSession_getActiveConfigID(self.session.handle, &mut config_id) };
        self.session.check(return_code, SzComponent::Session)?;
        Ok(config_id)
    }

    fn reinitialize(&self, config_id: ConfigId) -> SzResult<()> {
        // SAFETY: plain value call.
        let return_code = unsafe { crate::ffi::SzSession_reinit(self.session.handle, config_id) };
        self.session.check(return_code, SzComponent::Session)
    }
}

/// Builder for a session, from [`SzEnvironment::session_builder`].
///
/// It borrows the environment, so it needs no `Arc`. `name` and `settings` are required:
/// - `name`: unique among the open sessions; it names the session in errors and log records.
/// - `settings`: the SESSION groups of the settings (`SQL`, `HYBRID`, `DATA_ENCRYPTION`, `ER`,
///   `LDR`, `STORE`). A runtime group here is an error naming it (SENZ9810).
/// - `config_id` (optional): run this registered config instead of the repository's default.
#[derive(Clone)]
pub struct SzSessionBuilder<'a> {
    env: &'a dyn SzEnvironment,
    owns_native: bool,
    name: Option<String>,
    settings: Option<String>,
    config_id: Option<ConfigId>,
}

impl std::fmt::Debug for SzSessionBuilder<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SzSessionBuilder")
            .field("name", &self.name)
            .field("config_id", &self.config_id)
            .finish_non_exhaustive()
    }
}

impl<'a> SzSessionBuilder<'a> {
    pub(crate) fn new(env: &'a dyn SzEnvironment, owns_native: bool) -> Self {
        Self {
            env,
            owns_native,
            name: None,
            settings: None,
            config_id: None,
        }
    }

    /// Sets the session's name (required; unique among the open sessions).
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Sets the session settings JSON (required): the repository's session groups.
    pub fn settings(mut self, settings: &str) -> Self {
        self.settings = Some(settings.to_string());
        self
    }

    /// Runs this registered config instead of the repository's default. Accepts a [`ConfigId`]
    /// or an `Option<ConfigId>` (`None`, the default, runs the repository's default config).
    pub fn config_id(mut self, config_id: impl Into<Option<ConfigId>>) -> Self {
        self.config_id = config_id.into();
        self
    }

    /// Opens the session (`SzSession_open` / `SzSession_openWithConfigID`).
    ///
    /// A repository with no registered config opens too, so its config manager can register the
    /// first config; its engine reports no active config (SENZ9836) until the session is
    /// reinitialized.
    ///
    /// `#[must_use]`: `open()?.get_engine()?` compiles, but the temporary session is dropped (and
    /// closed) at the end of the statement, leaving an engine whose session is already gone.
    ///
    /// # Errors
    ///
    /// [`SzError::BadInput`] without a name or settings; [`SzError::EnvironmentDestroyed`] once
    /// the environment is destroyed; [`SzError::Configuration`] from an environment that does not
    /// own the native environment ([`SzEnvironmentCore::new`](crate::SzEnvironmentCore::new)); [`SzError::SessionCapReached`] past
    /// `PIPELINE.MAX_CONCURRENT_SESSIONS`; native errors for a name in use (SENZ9823), the same
    /// repository open twice (SENZ9826) or misplaced settings groups.
    #[must_use = "dropping the session closes it at once"]
    pub fn open(self) -> SzResult<SzSessionCore> {
        if self.env.is_destroyed() {
            return Err(SzError::environment_destroyed(
                "Cannot open a session: the environment has been destroyed",
            ));
        }
        if !self.owns_native {
            return Err(SzError::configuration(
                "Cannot open a session from SzEnvironmentCore::new: it does not own the native \
                 environment, so its destroy could not close the session; use \
                 SzEnvironmentCore::get_instance",
            ));
        }
        let name = self
            .name
            .ok_or_else(|| SzError::bad_input("A session needs a name (SzSessionBuilder::name)"))?;
        let settings = self.settings.ok_or_else(|| {
            SzError::bad_input("A session needs settings (SzSessionBuilder::settings)")
        })?;
        let name_c = str_to_c_string(&name)?;
        let settings_c = str_to_c_string(&settings)?;
        let mut handle: u64 = 0;
        // SAFETY: NUL-terminated strings alive for the call; the out-parameter is a live u64.
        let return_code = unsafe {
            match self.config_id {
                Some(id) => crate::ffi::SzSession_openWithConfigID(
                    name_c.as_ptr(),
                    settings_c.as_ptr(),
                    id,
                    &mut handle,
                ),
                None => {
                    crate::ffi::SzSession_open(name_c.as_ptr(), settings_c.as_ptr(), &mut handle)
                }
            }
        };
        check_rc(return_code, SzComponent::Session).map_err(|e| e.in_session(&name))?;
        Ok(SzSessionCore {
            session: SessionRef {
                handle,
                name: Arc::from(name),
            },
        })
    }
}

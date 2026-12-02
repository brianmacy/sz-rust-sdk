//! v5 F3: [`SzSessionCache`], the sessions of a farm process that serves many repositories.
//!
//! A REST farm or Lambda process can be asked for any repository. The cache opens a repository's
//! session on its first request, hands the same session to every later request, and sheds the
//! sessions nobody uses: at the session cap (`PIPELINE.MAX_CONCURRENT_SESSIONS`) it closes the
//! least recently used idle one to make room, and [`SzSessionCache::trim_idle`] closes those idle
//! past a limit.

use super::{SzEnvironmentCore, SzSessionCore};
use crate::error::{ErrorContext, SzComponent, SzError, SzResult};
use crate::traits::SzEnvironment;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The settings provider: a repository's session settings (credentials included) by name.
type SettingsProvider = dyn Fn(&str) -> SzResult<String> + Send + Sync;

/// SENZ9833: a close that cannot finish yet because a call on the session is still running.
const CLOSE_PENDING: i64 = 9833;

/// True when nobody outside the cache holds the session and no call on it is running: closing it
/// now neither pulls it from under a holder nor waits on a call.
fn is_free(session: &Arc<SzSessionCore>) -> bool {
    Arc::strong_count(session) == 1 && session.calls_in_flight() == 0
}

/// One repository's place in the cache.
enum Slot {
    /// Open and handed out on request.
    Open {
        session: Arc<SzSessionCore>,
        last_used: Instant,
    },
    /// One thread is opening or closing this repository's session outside the lock; others wait.
    Busy,
    /// Shed but not closed yet: invalidated or faulted while still held or in a call, or its close
    /// timed out with a call in flight (SENZ9833). Never handed out. It still holds its cap slot
    /// and its repository; the first pass that finds it free closes it.
    Retired(Arc<SzSessionCore>),
}

impl Slot {
    /// The slot's place in the close order when it can be closed now without waiting, `None`
    /// otherwise: free open sessions last used by `used_by`, least recently used first; then free
    /// retired ones.
    fn close_order(&self, used_by: Option<Instant>) -> Option<(u8, Option<Instant>)> {
        match self {
            Slot::Open { session, last_used }
                if is_free(session) && used_by.is_some_and(|t| *last_used <= t) =>
            {
                Some((0, Some(*last_used)))
            }
            Slot::Retired(session) if is_free(session) => Some((1, None)),
            _ => None,
        }
    }

    /// Takes the session out of a free open or retired slot, leaving it [`Slot::Busy`]. Free is
    /// checked under the cache lock, and the cache clones an `Arc` only under it, so the unwrap
    /// succeeds; were it to fail, the slot is put back untouched.
    fn take_free(&mut self) -> Option<SzSessionCore> {
        if !matches!(self, Slot::Open { session, .. } | Slot::Retired(session) if is_free(session))
        {
            return None;
        }
        match std::mem::replace(self, Slot::Busy) {
            Slot::Open { session, last_used } => Arc::try_unwrap(session)
                .map_err(|session| *self = Slot::Open { session, last_used })
                .ok(),
            Slot::Retired(session) => Arc::try_unwrap(session)
                .map_err(|session| *self = Slot::Retired(session))
                .ok(),
            Slot::Busy => None,
        }
    }
}

/// How a close outside the lock ended.
enum CloseOutcome {
    /// The session is closed; its slot is free.
    Closed,
    /// The close timed out (SENZ9833); the session is back in its slot, retired.
    Retired,
    /// Any other failure; the session was consumed.
    Failed(SzError),
}

/// Opens a session per repository on demand, reuses it, and sheds idle ones (v5 F3).
///
/// Keyed by repository name, which is also the session's name. The settings provider supplies a
/// repository's session settings, credentials included, from the service's own registry (e.g. a
/// secrets manager) each time the cache opens it; the cache stores none of them.
///
/// - [`get`](Self::get) opens lazily and hands every caller the same `Arc`.
/// - At the session cap (`PIPELINE.MAX_CONCURRENT_SESSIONS`, a runtime setting) it closes the
///   least recently used idle session and retries the open once. When no session can be closed it
///   returns [`SzError::SessionCapReached`] (SENZ9819). Two threads at the cap at once can take
///   each other's freed slot; the loser gets SENZ9819, which is `Retryable`.
/// - [`trim_idle`](Self::trim_idle) closes the sessions not handed out by a `get` for longer than
///   the `idle` limit. There is no background thread: call it from the service's timer.
/// - [`invalidate`](Self::invalidate) sheds a repository's session (e.g. after
///   [`SzError::SessionFaulted`]); the next `get` opens a new one.
///
/// **Busy sessions are never closed.** A session is busy while anyone outside the cache holds its
/// `Arc` or a call on it is running, through the session or an engine, config manager or
/// diagnostic derived from it ([`SzSessionCore::calls_in_flight`]). So
/// `cache.get(r)?.get_engine()?.add_record(..)` is safe: the call keeps the session busy.
/// Between calls, an engine alone does not: hold the `Arc` across multi-call work such as an
/// export.
///
/// **Faulted sessions restart.** A session whose call returned SENZ9824 ([`SzSessionCore::is_faulted`])
/// is never handed out again: the next `get` closes it, once nobody holds it and no call on it is
/// running, and opens it again; until then that `get` fails fast with a `Retryable` SENZ9833
/// error. A fault seen another way (the first call after a fault returns the cause, e.g. SENZ9825)
/// is shed with [`invalidate`](Self::invalidate).
///
/// **Retired sessions.** A shed session that cannot be closed yet (held, in a call, or its close
/// timed out, SENZ9833) is kept *retired*: never handed out, still holding its cap slot and its
/// repository. It is closed by the first `trim_idle`, cap eviction (after every idle session) or
/// `get` of its repository that finds it free, so a request does not wait a close timeout on a
/// session it knows is busy. A `get` of its repository meanwhile fails fast with a `Retryable`
/// error coded SENZ9833. One exception: a call started through a bare engine (one whose session
/// `Arc` was already dropped) after the cache chose that session to close is not seen; the close
/// then waits for that call, up to `PIPELINE.SESSION_CLOSE_TIMEOUT_MS`, and on a timeout the
/// session is retired. Hold the `Arc` across a request and this cannot happen.
///
/// **Threads.** `get` is called from many request threads at once. The cache lock is held only to
/// read and update the map: the settings provider and every native open and close run outside it,
/// so a slow open never blocks requests for other repositories. Each repository is marked busy
/// while one thread opens or closes it, so concurrent gets of one repository wait for that open
/// instead of opening it twice (a second session would hold its own connections and caches). The
/// settings provider, and a
/// log callback during the cache's own open or close, must not call the cache for the repository
/// being opened or closed: that thread would wait on itself.
///
/// Dropping the cache drops its sessions: those nobody holds close at once; held ones close when
/// their last `Arc` drops. The environment's destroy closes them all.
///
/// ```no_run
/// # use sz_rust_sdk::helpers::{ExampleEnvironment, test_repo_settings};
/// use sz_rust_sdk::prelude::*;
/// use std::sync::Arc;
/// use std::time::Duration;
///
/// # let env = ExampleEnvironment::initialize("doctest_session_cache")?;
/// // The provider reads the repository's settings from the service's own registry.
/// let cache = SzSessionCache::new(
///     Arc::clone(&env),
///     |repository: &str| Ok(test_repo_settings(repository)),
///     Duration::from_secs(300),
/// );
/// let session = cache.get("customers")?; // opens on first use
/// let engine = session.get_engine()?;
/// // ... serve the request ...
/// drop(engine);
/// drop(session);
/// cache.trim_idle()?; // from the service's timer
/// # Ok::<(), SzError>(())
/// ```
pub struct SzSessionCache {
    env: Arc<SzEnvironmentCore>,
    settings: Box<SettingsProvider>,
    idle: Duration,
    slots: Mutex<HashMap<String, Slot>>,
    changed: Condvar,
}

impl std::fmt::Debug for SzSessionCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let slots = self.lock();
        let retired = slots
            .values()
            .filter(|slot| matches!(slot, Slot::Retired(_)))
            .count();
        f.debug_struct("SzSessionCache")
            .field("slots", &slots.len())
            .field("retired", &retired)
            .field("idle", &self.idle)
            .finish_non_exhaustive()
    }
}

/// What a get found for its repository.
enum Claim<'a> {
    /// Open: the shared session.
    Ready(Arc<SzSessionCore>),
    /// Absent: this thread opens it.
    Open(BusyClaim<'a>),
    /// Retired and free: this thread closes it, then opens the repository again.
    Restart(BusyClaim<'a>, SzSessionCore),
    /// Retired and still in use: fail fast.
    Unavailable(SzError),
}

/// This thread's claim on a repository's slot, marked [`Slot::Busy`] while it opens or closes
/// the session outside the lock. Dropping it frees a slot still busy (an open or close that
/// failed, or a panic in the settings provider) and wakes the waiters.
struct BusyClaim<'a> {
    cache: &'a SzSessionCache,
    repository: String,
}

impl BusyClaim<'_> {
    /// Sets the slot's final state.
    fn settle(&self, slot: Slot) {
        self.cache.lock().insert(self.repository.clone(), slot);
    }

    /// Closes `session` outside the lock. A timed-out close puts it back, retired.
    fn close(self, session: SzSessionCore) -> CloseOutcome {
        match session.close() {
            Ok(()) => CloseOutcome::Closed,
            // Already closed (the environment's destroy), or deferred to the end of the call
            // this thread is inside (a log callback): nothing more to do.
            Err(err)
                if matches!(
                    err.error(),
                    SzError::SessionClosed(_) | SzError::CloseInCall(_)
                ) =>
            {
                CloseOutcome::Closed
            }
            Err(err) => match err.into_parts() {
                (_, Some(session)) => {
                    self.settle(Slot::Retired(Arc::new(session)));
                    CloseOutcome::Retired
                }
                (error, None) => CloseOutcome::Failed(error),
            },
        }
    }
}

impl Drop for BusyClaim<'_> {
    fn drop(&mut self) {
        let mut slots = self.cache.lock();
        if matches!(slots.get(&self.repository), Some(Slot::Busy)) {
            slots.remove(&self.repository);
        }
        drop(slots);
        self.cache.changed.notify_all();
    }
}

impl SzSessionCache {
    /// Creates an empty cache over `env`; it opens nothing until [`get`](Self::get).
    ///
    /// * `settings` - a repository's session settings (the SESSION groups, credentials included)
    ///   by repository name; called on each open, outside the cache lock. It must not call this
    ///   cache for the repository it is asked for.
    /// * `idle` - how long a session may go without a [`get`](Self::get) before
    ///   [`trim_idle`](Self::trim_idle) closes it.
    pub fn new(
        env: Arc<SzEnvironmentCore>,
        settings: impl Fn(&str) -> SzResult<String> + Send + Sync + 'static,
        idle: Duration,
    ) -> Self {
        Self {
            env,
            settings: Box::new(settings),
            idle,
            slots: Mutex::new(HashMap::new()),
            changed: Condvar::new(),
        }
    }

    /// The session of `repository`, opened on first use, and opened again after it faulted or
    /// was invalidated.
    ///
    /// # Errors
    ///
    /// - [`SzError::SessionCapReached`] (SENZ9819) at the cap with no idle session to close.
    /// - [`SzError::Retryable`] coded SENZ9833, at once, while `repository`'s retired session is
    ///   still held or in a call.
    /// - [`SzError::EnvironmentDestroyed`] once the environment is destroyed.
    /// - The settings provider's error, or the native open's (e.g. SENZ9825 when the repository
    ///   holds another identity than the settings' `STORE.TENANT_UUID`).
    pub fn get(&self, repository: &str) -> SzResult<Arc<SzSessionCore>> {
        loop {
            if self.env.is_destroyed() {
                return Err(SzError::environment_destroyed(
                    "SzSessionCache: the environment has been destroyed",
                ));
            }
            match self.claim(repository) {
                Claim::Ready(session) => return Ok(session),
                Claim::Open(claim) => return self.open_claimed(claim),
                Claim::Unavailable(error) => return Err(error),
                Claim::Restart(claim, session) => match claim.close(session) {
                    CloseOutcome::Closed => continue,
                    CloseOutcome::Retired => return Err(close_pending(repository)),
                    CloseOutcome::Failed(error) => return Err(error),
                },
            }
        }
    }

    /// Sheds `repository`'s session, e.g. after a call on it returned
    /// [`SzError::SessionFaulted`]: no `get` hands it out again, and the next `get` opens a new
    /// one. It is closed now when nobody holds it and no call on it is running; otherwise it is
    /// retired and closed by the first pass that finds it free (see the type's docs). Nothing to
    /// do when the cache has no session for `repository`.
    ///
    /// It sheds whichever session the repository has now. Call it while still holding the `Arc`
    /// of the session that failed: the cache never replaces a held session, so it then sheds that
    /// one. After the `Arc` is dropped, another request's `get` may already have restarted the
    /// repository, and this would shed the new, healthy session (one spurious restart).
    ///
    /// # Errors
    ///
    /// A close failure other than a timeout (a timed-out close leaves the session retired).
    pub fn invalidate(&self, repository: &str) -> SzResult<()> {
        let taken = {
            let mut slots = self.wait_idle(self.lock(), repository);
            let Some(slot) = slots.get_mut(repository) else {
                return Ok(());
            };
            if let Slot::Open { session, .. } = slot {
                *slot = Slot::Retired(Arc::clone(session));
            }
            slot.take_free()
                .map(|session| (self.busy(repository), session))
        };
        match taken.map(|(claim, session)| claim.close(session)) {
            Some(CloseOutcome::Failed(error)) => Err(error),
            _ => Ok(()),
        }
    }

    /// Closes every session not handed out for longer than the `idle` limit, and every retired
    /// session that is free. Busy sessions are skipped. Returns how many sessions it closed.
    ///
    /// # Errors
    ///
    /// The first close failure other than a timeout, after trying every session. A close that
    /// times out (SENZ9833) is not an error: the session is retired.
    pub fn trim_idle(&self) -> SzResult<usize> {
        let used_by = Instant::now().checked_sub(self.idle);
        let mut tried = HashSet::new();
        let (mut closed, mut failure) = (0, None);
        while let Some((claim, session)) = self.take_next(&mut tried, used_by) {
            match claim.close(session) {
                CloseOutcome::Closed => closed += 1,
                CloseOutcome::Retired => {}
                CloseOutcome::Failed(error) => {
                    failure.get_or_insert(error);
                }
            }
        }
        failure.map_or(Ok(closed), Err)
    }

    /// How many sessions are open and ready to hand out (not retired, opening or closing).
    pub fn len(&self) -> usize {
        self.lock()
            .values()
            .filter(|slot| matches!(slot, Slot::Open { .. }))
            .count()
    }

    /// True when no session is open and ready to hand out.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// True when `repository`'s session is open and ready to hand out.
    pub fn contains(&self, repository: &str) -> bool {
        matches!(self.lock().get(repository), Some(Slot::Open { .. }))
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Slot>> {
        self.slots.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits while another thread opens or closes `repository`.
    fn wait_idle<'a>(
        &self,
        mut slots: MutexGuard<'a, HashMap<String, Slot>>,
        repository: &str,
    ) -> MutexGuard<'a, HashMap<String, Slot>> {
        while matches!(slots.get(repository), Some(Slot::Busy)) {
            slots = self
                .changed
                .wait(slots)
                .unwrap_or_else(PoisonError::into_inner);
        }
        slots
    }

    fn busy(&self, repository: &str) -> BusyClaim<'_> {
        BusyClaim {
            cache: self,
            repository: repository.to_string(),
        }
    }

    /// Finds `repository`'s slot: the open session, or a claim to open or restart it. A faulted
    /// open session is retired first.
    fn claim(&self, repository: &str) -> Claim<'_> {
        let mut slots = self.wait_idle(self.lock(), repository);
        let Some(slot) = slots.get_mut(repository) else {
            slots.insert(repository.to_string(), Slot::Busy);
            return Claim::Open(self.busy(repository));
        };
        if let Slot::Open { session, last_used } = slot {
            if !session.is_faulted() {
                *last_used = Instant::now();
                return Claim::Ready(Arc::clone(session));
            }
            *slot = Slot::Retired(Arc::clone(session));
        }
        match slot.take_free() {
            Some(session) => Claim::Restart(self.busy(repository), session),
            None => Claim::Unavailable(close_pending(repository)),
        }
    }

    /// Opens the claimed repository's session; at the cap, closes one idle session and retries
    /// once.
    fn open_claimed(&self, claim: BusyClaim<'_>) -> SzResult<Arc<SzSessionCore>> {
        let settings = (self.settings)(&claim.repository)?;
        let session = match self.open(&claim.repository, &settings) {
            Err(SzError::SessionCapReached(_)) if self.make_room()? => {
                self.open(&claim.repository, &settings)
            }
            other => other,
        }?;
        let session = Arc::new(session);
        claim.settle(Slot::Open {
            session: Arc::clone(&session),
            last_used: Instant::now(),
        });
        Ok(session)
    }

    fn open(&self, repository: &str, settings: &str) -> SzResult<SzSessionCore> {
        self.env
            .session_builder()
            .name(repository)
            .settings(settings)
            .open()
    }

    /// Closes one session to free a cap slot: the least recently used idle one, else a free
    /// retired one. `false` when none could be closed.
    fn make_room(&self) -> SzResult<bool> {
        let mut tried = HashSet::new();
        while let Some((claim, session)) = self.take_next(&mut tried, Some(Instant::now())) {
            match claim.close(session) {
                CloseOutcome::Closed => return Ok(true),
                CloseOutcome::Retired => {}
                CloseOutcome::Failed(error) => return Err(error),
            }
        }
        Ok(false)
    }

    /// Claims the first free session in the close order ([`Slot::close_order`]) not yet `tried`,
    /// and takes it out of its slot to close.
    fn take_next(
        &self,
        tried: &mut HashSet<String>,
        used_by: Option<Instant>,
    ) -> Option<(BusyClaim<'_>, SzSessionCore)> {
        let mut slots = self.lock();
        loop {
            let (_, repository) = slots
                .iter()
                .filter(|(repository, _)| !tried.contains(*repository))
                .filter_map(|(repository, slot)| Some((slot.close_order(used_by)?, repository)))
                .min()?;
            let repository = repository.clone();
            tried.insert(repository.clone());
            if let Some(session) = slots.get_mut(&repository).and_then(Slot::take_free) {
                return Some((self.busy(&repository), session));
            }
        }
    }
}

/// The fail-fast error of a repository whose retired session cannot be closed yet.
fn close_pending(repository: &str) -> SzError {
    SzError::Retryable(ErrorContext::with_code(
        format!(
            "SzSessionCache: session [{repository}] is being shed and is still held or in a call; \
             retry once it is released"
        ),
        CLOSE_PENDING,
        SzComponent::Session,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::helpers::ExampleEnvironment;
    use crate::prelude::*;
    use std::sync::mpsc;
    use std::thread;

    /// The close timeout this test binary runs with: short, so the timed-out close returns fast.
    /// The lib's unit tests have no other environment user, so the runtime setting is free here.
    const CLOSE_TIMEOUT_MS: &str = "1000";

    /// How long the held call waits to be released before it gives up (a failure, not a hang).
    const HOLD_LIMIT: Duration = Duration::from_secs(60);

    /// A close the cache runs that times out with a call in flight (SENZ9833) puts the session
    /// back in its slot, retired: never handed out, a `get` fails fast, and the first pass that
    /// finds it free closes it. A call started through a bare engine after the cache chose the
    /// session is the race that leads here; the test runs the close on a held call directly.
    #[test]
    fn a_close_that_times_out_puts_the_session_back_retired() -> SzResult<()> {
        let mut settings: serde_json::Value =
            serde_json::from_str(&ExampleEnvironment::runtime_settings()?)?;
        settings["PIPELINE"]["SESSION_CLOSE_TIMEOUT_MS"] = CLOSE_TIMEOUT_MS.into();
        let env = SzEnvironmentCore::get_instance("sz-cache-unit", &settings.to_string(), false)?;
        let repository = "sz_cache_unit_close_timeout";
        let session =
            ExampleEnvironment::open_session_with_data_sources(&env, repository, &["TEST"])?;
        let engine = session.get_engine()?;
        let logging = env.get_logging()?;
        let previous = logging.get_default_log_level()?;
        logging.set_default_log_level(SzLogLevel::Trace)?;
        let cache = SzSessionCache::new(
            Arc::clone(&env),
            |_: &str| {
                Err(SzError::bad_input(
                    "this test opens no session through the cache",
                ))
            },
            Duration::from_secs(3600),
        );

        let (held_tx, held_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        thread::scope(|scope| -> SzResult<()> {
            // A call on the session, held in flight inside its own thread's log callback.
            let holder = scope.spawn(|| -> SzResult<()> {
                let held = Mutex::new(Some((held_tx, release_rx)));
                let registration =
                    logging.register_thread_local(SzLogLevel::Trace, move |_record| {
                        if let Some((held, release)) = held.lock().unwrap().take() {
                            let _ = held.send(());
                            let _ = release.recv_timeout(HOLD_LIMIT);
                        }
                    })?;
                // Its outcome is not under test: the session is closing under it.
                let _ = engine.add_record("TEST", "1", r#"{"NAME_FULL": "Robert Smith"}"#, None);
                drop(registration);
                Ok(())
            });
            held_rx
                .recv_timeout(HOLD_LIMIT)
                .expect("the held call logged nothing on its thread");

            cache.lock().insert(repository.to_string(), Slot::Busy);
            let outcome = cache.busy(repository).close(session);
            assert!(matches!(outcome, CloseOutcome::Retired), "not retired");
            assert!(
                matches!(cache.lock().get(repository), Some(Slot::Retired(_))),
                "the session is not back in its slot"
            );
            assert!(
                !cache.contains(repository),
                "a retired session is not handed out"
            );
            let pending = cache.get(repository);
            assert!(
                matches!(&pending, Err(e @ SzError::Retryable(_)) if e.error_code() == Some(9833)),
                "a get of it while the call runs fails fast: {pending:?}"
            );

            release_tx.send(()).expect("release the held call");
            holder.join().expect("holder thread")
        })?;
        logging.set_default_log_level(previous)?;

        assert_eq!(
            cache.trim_idle()?,
            1,
            "the first pass that finds it free closes it"
        );
        assert!(cache.lock().get(repository).is_none());
        drop(cache);
        ExampleEnvironment::cleanup(env)
    }
}

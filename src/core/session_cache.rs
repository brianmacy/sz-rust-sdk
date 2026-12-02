//! v5 F3: [`SzSessionCache`], the sessions of a farm process that serves many repositories.
//!
//! A REST farm or Lambda process can be asked for any repository. The cache opens a repository's
//! session on its first request, hands the same session to every later request, and sheds the
//! sessions nobody uses: at the session cap (`PIPELINE.MAX_CONCURRENT_SESSIONS`) it closes the
//! least recently used idle one to make room, and [`SzSessionCache::trim_idle`] closes those idle
//! past a limit.

use super::{SzEnvironmentCore, SzSessionCore};
use crate::error::{SzError, SzResult};
use crate::traits::SzEnvironment;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The settings provider: a repository's session settings (credentials included) by name.
type SettingsProvider = dyn Fn(&str) -> SzResult<String> + Send + Sync;

/// One repository's place in the cache.
enum Slot {
    /// Open and handed out on request.
    Open {
        session: Arc<SzSessionCore>,
        last_used: Instant,
    },
    /// One thread is opening or closing this repository's session outside the lock; others wait.
    Busy,
    /// Its close timed out with a call in flight (SENZ9833): still open natively, faulted, holding
    /// its cap slot and its repository. Never handed out; every later pass closes it again.
    Draining(SzSessionCore),
}

impl Slot {
    /// The slot's place in the close order when it can be closed now, `None` otherwise. Draining
    /// sessions come first (they hold a cap slot and serve nobody), then open sessions nobody
    /// holds and none used after `used_by`, least recently used first.
    fn close_order(&self, used_by: Option<Instant>) -> Option<(u8, Option<Instant>)> {
        match self {
            Slot::Draining(_) => Some((0, None)),
            Slot::Open { session, last_used }
                if Arc::strong_count(session) == 1 && used_by.is_some_and(|t| *last_used <= t) =>
            {
                Some((1, Some(*last_used)))
            }
            _ => None,
        }
    }
}

/// How a close outside the lock ended.
enum CloseOutcome {
    /// The session is closed; its slot is free.
    Closed,
    /// The close timed out (SENZ9833); the session is back in its slot, draining.
    Draining(SzError),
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
///   least recently used idle session and retries the open once. When every session is busy it
///   returns [`SzError::SessionCapReached`] (SENZ9819).
/// - [`trim_idle`](Self::trim_idle) closes the sessions idle longer than the `idle` limit. There
///   is no background thread: call it from the service's own timer or request path.
///
/// A session is **busy** while anyone outside the cache holds its `Arc`; only idle sessions are
/// closed. Engines and config managers derived from a session do not keep it busy (they hold no
/// `Arc`, spec §5): hold the `Arc` for as long as you use them. A call still running on a session
/// that is closed is drained by the native close (bounded by `PIPELINE.SESSION_CLOSE_TIMEOUT_MS`).
///
/// **A close that times out** (SENZ9833, a call still in flight) leaves the session open and
/// faulted, holding its cap slot and its repository, and nothing closes it on its own. The cache
/// keeps it as *draining*: never handed out, closed again first whenever the cache makes room,
/// trims, or is asked for that repository (that get returns the SENZ9833 error while the call is
/// still running). Each such retry can wait up to the close timeout.
///
/// **Threads.** `get` is called from many request threads at once. The cache lock is held only to
/// read and update the map: the settings provider and every native open and close run outside it,
/// so a slow open or a close draining a call never blocks requests for other repositories. Each
/// repository is marked busy while one thread opens or closes it, so concurrent gets of one
/// repository wait for that open instead of opening it twice (which the engine refuses,
/// SENZ9826).
///
/// Dropping the cache drops its sessions: those nobody holds close at once (a draining one closes
/// again in its drop); held ones close when their last `Arc` drops. The environment's destroy
/// closes them all.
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
/// // ... serve the request, holding `session` while `engine` is in use ...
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
        f.debug_struct("SzSessionCache")
            .field("open", &self.len())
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
    /// Draining: this thread closes it again first.
    Drain(BusyClaim<'a>, SzSessionCore),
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

    /// Closes `session` outside the lock. A timed-out close puts it back as draining.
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
                (error, Some(session)) => {
                    self.settle(Slot::Draining(session));
                    CloseOutcome::Draining(error)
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
    ///   by repository name; called on each open, outside the cache lock.
    /// * `idle` - how long a session may go unused before [`trim_idle`](Self::trim_idle) closes
    ///   it.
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

    /// The session of `repository`, opened on first use.
    ///
    /// # Errors
    ///
    /// - [`SzError::SessionCapReached`] (SENZ9819) at the cap with no idle session to close.
    /// - [`SzError::Retryable`] (SENZ9833) when `repository`'s session is draining and its close
    ///   timed out again: a call on it is still running.
    /// - [`SzError::EnvironmentDestroyed`] once the environment is destroyed.
    /// - The settings provider's error, or the native open's (e.g. SENZ9826 when the repository
    ///   is open in a session outside this cache).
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
                Claim::Drain(claim, session) => match claim.close(session) {
                    CloseOutcome::Closed => continue,
                    CloseOutcome::Draining(error) | CloseOutcome::Failed(error) => {
                        return Err(error);
                    }
                },
            }
        }
    }

    /// Closes every session idle longer than the `idle` limit, and retries the close of every
    /// draining session. Returns how many sessions it closed.
    ///
    /// # Errors
    ///
    /// The first close failure other than a timeout, after trying every session. A close that
    /// times out again (SENZ9833) is not an error: the session stays draining.
    pub fn trim_idle(&self) -> SzResult<usize> {
        let used_by = Instant::now().checked_sub(self.idle);
        let mut tried = HashSet::new();
        let (mut closed, mut failure) = (0, None);
        while let Some((claim, session)) = self.take_next(&mut tried, used_by) {
            match claim.close(session) {
                CloseOutcome::Closed => closed += 1,
                CloseOutcome::Draining(_) => {}
                CloseOutcome::Failed(error) => {
                    failure.get_or_insert(error);
                }
            }
        }
        failure.map_or(Ok(closed), Err)
    }

    /// How many sessions are open and ready to hand out (not draining, opening or closing).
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

    /// Finds `repository`'s slot: the open session, or a claim to open or drain it. Waits while
    /// another thread opens or closes it.
    fn claim(&self, repository: &str) -> Claim<'_> {
        let mut slots = self.lock();
        loop {
            match slots.get_mut(repository) {
                Some(Slot::Open { session, last_used }) => {
                    *last_used = Instant::now();
                    return Claim::Ready(Arc::clone(session));
                }
                Some(Slot::Busy) => {
                    slots = self
                        .changed
                        .wait(slots)
                        .unwrap_or_else(PoisonError::into_inner);
                }
                Some(Slot::Draining(_)) | None => break,
            }
        }
        let claim = BusyClaim {
            cache: self,
            repository: repository.to_string(),
        };
        match slots.insert(repository.to_string(), Slot::Busy) {
            Some(Slot::Draining(session)) => Claim::Drain(claim, session),
            _ => Claim::Open(claim),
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

    /// Closes one session to free a cap slot: draining ones first, then the least recently used
    /// idle one. `false` when none could be closed.
    fn make_room(&self) -> SzResult<bool> {
        let mut tried = HashSet::new();
        while let Some((claim, session)) = self.take_next(&mut tried, Some(Instant::now())) {
            match claim.close(session) {
                CloseOutcome::Closed => return Ok(true),
                CloseOutcome::Draining(_) => {}
                CloseOutcome::Failed(error) => return Err(error),
            }
        }
        Ok(false)
    }

    /// Claims the first session in the close order ([`Slot::close_order`]) not yet `tried`, and
    /// takes it out of its slot to close.
    fn take_next(
        &self,
        tried: &mut HashSet<String>,
        used_by: Option<Instant>,
    ) -> Option<(BusyClaim<'_>, SzSessionCore)> {
        let mut slots = self.lock();
        let (_, repository) = slots
            .iter()
            .filter(|(repository, _)| !tried.contains(*repository))
            .filter_map(|(repository, slot)| Some((slot.close_order(used_by)?, repository)))
            .min()?;
        let repository = repository.clone();
        tried.insert(repository.clone());
        let slot = slots.get_mut(&repository)?;
        let session = match std::mem::replace(slot, Slot::Busy) {
            Slot::Draining(session) => session,
            // Nobody else holds it (close_order) and clones happen only under this lock.
            Slot::Open { session, last_used } => match Arc::try_unwrap(session) {
                Ok(session) => session,
                Err(session) => {
                    *slot = Slot::Open { session, last_used };
                    return None;
                }
            },
            Slot::Busy => return None,
        };
        Some((
            BusyClaim {
                cache: self,
                repository,
            },
            session,
        ))
    }
}

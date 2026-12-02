//! v5 F3: `SzSessionCache` opens sessions on demand, reuses them, sheds idle ones, at the session
//! cap closes the least-recently-used idle session to make room, never closes a busy session (held
//! or in a call), and restarts a faulted or invalidated one.
//!
//! Its own test binary: the session cap (`PIPELINE.MAX_CONCURRENT_SESSIONS`) and the close timeout
//! (`PIPELINE.SESSION_CLOSE_TIMEOUT_MS`) are runtime settings, fixed for the life of the process.
//! Real engine; in-memory (`internal://`) repositories, one per name, and SQLite files for the
//! faulted-session test. Test data: `tests/data/session_cache.json`.

use serde_json::Value;
use serial_test::serial;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};
use sz_rust_sdk::helpers::{ExampleEnvironment, test_repo_settings};
use sz_rust_sdk::prelude::*;

/// `tests/data/session_cache.json`.
fn data() -> SzResult<Value> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/session_cache.json");
    let text = std::fs::read_to_string(&path)
        .map_err(|e| SzError::bad_input(format!("cannot read {}: {e}", path.display())))?;
    Ok(serde_json::from_str(&text)?)
}

/// An unsigned field of the test data.
fn number(key: &str) -> SzResult<u64> {
    data()?[key]
        .as_u64()
        .ok_or_else(|| SzError::bad_input(format!("session_cache.json: {key}")))
}

/// A string field of the test data.
fn text(key: &str) -> SzResult<String> {
    data()?[key]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| SzError::bad_input(format!("session_cache.json: {key}")))
}

/// The detected runtime settings plus the test data's `runtime_settings` (session cap 2, short
/// close timeout).
fn runtime_settings() -> SzResult<Value> {
    let mut settings: Value = serde_json::from_str(&ExampleEnvironment::runtime_settings()?)?;
    let overrides = data()?["runtime_settings"].clone();
    let groups = overrides
        .as_object()
        .ok_or_else(|| SzError::bad_input("session_cache.json: runtime_settings"))?;
    for (group, values) in groups {
        let values = values
            .as_object()
            .ok_or_else(|| SzError::bad_input(format!("runtime_settings.{group}")))?;
        for (key, value) in values {
            settings[group][key] = value.clone();
        }
    }
    Ok(settings)
}

/// The process's environment, on [`runtime_settings`].
fn environment() -> SzResult<Arc<SzEnvironmentCore>> {
    SzEnvironmentCore::get_instance("sz-session-cache", &runtime_settings()?.to_string(), false)
}

/// The close timeout this process runs with.
fn close_timeout() -> SzResult<Duration> {
    let millis = data()?["runtime_settings"]["PIPELINE"]["SESSION_CLOSE_TIMEOUT_MS"]
        .as_str()
        .and_then(|ms| ms.parse().ok())
        .ok_or_else(|| SzError::bad_input("session_cache.json: SESSION_CLOSE_TIMEOUT_MS"))?;
    Ok(Duration::from_millis(millis))
}

/// The test data's repository names, prefixed with the test's name so each test has its own.
fn repositories(test: &str) -> SzResult<[String; 3]> {
    let names: Vec<String> = data()?["repositories"]
        .as_array()
        .ok_or_else(|| SzError::bad_input("session_cache.json: repositories"))?
        .iter()
        .map(|name| {
            name.as_str()
                .map(|name| format!("{test}-{name}"))
                .ok_or_else(|| SzError::bad_input("session_cache.json: repository name"))
        })
        .collect::<SzResult<_>>()?;
    names
        .try_into()
        .map_err(|_| SzError::bad_input("session_cache.json: three repositories"))
}

/// A cache whose settings come from `settings`, and the count of settings-provider calls (one
/// per open).
fn cache_with(
    env: &Arc<SzEnvironmentCore>,
    idle: Duration,
    settings: impl Fn(&str) -> SzResult<String> + Send + Sync + 'static,
) -> (SzSessionCache, Arc<AtomicUsize>) {
    let opens = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&opens);
    let cache = SzSessionCache::new(
        Arc::clone(env),
        move |repository: &str| {
            counter.fetch_add(1, Ordering::SeqCst);
            settings(repository)
        },
        idle,
    );
    (cache, opens)
}

/// A cache over in-memory repositories.
fn cache(env: &Arc<SzEnvironmentCore>, idle: Duration) -> (SzSessionCache, Arc<AtomicUsize>) {
    cache_with(env, idle, |repository| Ok(test_repo_settings(repository)))
}

/// An idle limit no test reaches.
const NEVER_IDLE: Duration = Duration::from_secs(3600);

fn is_session_closed<T: std::fmt::Debug>(result: &SzResult<T>) -> bool {
    matches!(result, Err(SzError::SessionClosed(_)))
}

/// The cache's fail-fast error for a session being shed: `Retryable`, coded SENZ9833.
fn is_close_pending<T: std::fmt::Debug>(result: &SzResult<T>) -> bool {
    matches!(result, Err(e @ SzError::Retryable(_)) if e.error_code() == Some(9833))
}

/// Registers a config with the probe data source in the session's repository and activates it.
fn bootstrap(env: &SzEnvironmentCore, session: &SzSessionCore) -> SzResult<()> {
    let config = env.create_config()?;
    config.register_data_source(&text("probe_data_source")?)?;
    let config_mgr = session.get_config_manager()?;
    let config_id = config_mgr.register_config(&config.export()?, Some("session cache test"))?;
    config_mgr.set_default_config_id(config_id)?;
    session.reinitialize(config_id)
}

/// An engine of `repository`'s session, the repository bootstrapped; the cache's `Arc` is not
/// held.
fn engine_of(
    env: &SzEnvironmentCore,
    cache: &SzSessionCache,
    repository: &str,
) -> SzResult<Box<dyn SzEngine>> {
    let session = cache.get(repository)?;
    bootstrap(env, &session)?;
    session.get_engine()
}

/// Runs `body` while a call on `engine` (an `add_record`) is held in flight on another thread,
/// inside that thread's own log callback; then releases the call and waits for it.
fn with_call_held<T>(
    env: &SzEnvironmentCore,
    engine: &dyn SzEngine,
    body: impl FnOnce() -> SzResult<T>,
) -> SzResult<T> {
    let hold_limit = Duration::from_secs(number("hold_limit_secs")?);
    let probe = data()?["probe_record"].to_string();
    let (data_source, record_id) = (text("probe_data_source")?, text("probe_record_id")?);
    let logging = env.get_logging()?;
    let previous = logging.get_default_log_level()?;
    logging.set_default_output(SzLogOutput::Null)?;
    logging.set_default_log_level(SzLogLevel::Trace)?;

    let (held_tx, held_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let outcome = thread::scope(|scope| -> SzResult<T> {
        let holder = scope.spawn(|| -> SzResult<()> {
            let held = Mutex::new(Some((held_tx, release_rx)));
            let registration = logging.register_thread_local(SzLogLevel::Trace, move |_| {
                if let Some((held, release)) = held.lock().unwrap().take() {
                    let _ = held.send(());
                    let _ = release.recv_timeout(hold_limit);
                }
            })?;
            // Its outcome is not under test.
            let _ = engine.add_record(&data_source, &record_id, &probe, None);
            drop(registration);
            Ok(())
        });
        held_rx
            .recv_timeout(hold_limit)
            .expect("the held call logged nothing on its thread");
        let outcome = body();
        release_tx.send(()).expect("release the held call");
        holder.join().expect("holder thread")?;
        outcome
    });
    logging.set_default_log_level(previous)?;
    logging.set_default_output(SzLogOutput::Stderr)?;
    outcome
}

/// Two gets of one repository open it once, on the first get, and return the same session.
#[test]
#[serial]
fn opens_lazily_and_reuses() -> SzResult<()> {
    let env = environment()?;
    let [a, ..] = repositories("lazy")?;
    let (cache, opens) = cache(&env, NEVER_IDLE);
    assert!(cache.is_empty());
    assert_eq!(opens.load(Ordering::SeqCst), 0, "new() opens nothing");

    let first = cache.get(&a)?;
    let second = cache.get(&a)?;
    assert!(Arc::ptr_eq(&first, &second), "the same session");
    assert_eq!(opens.load(Ordering::SeqCst), 1, "opened once");
    assert_eq!(first.name(), a.as_str());
    assert_eq!(cache.len(), 1);
    assert!(cache.contains(&a));
    Ok(())
}

/// With a cap of 2, getting a, b and c (none held) closes a, the least recently used.
#[test]
#[serial]
fn evicts_lru_idle_at_cap() -> SzResult<()> {
    let env = environment()?;
    let [a, b, c] = repositories("evict")?;
    let (cache, _) = cache(&env, NEVER_IDLE);
    let engine_a = cache.get(&a)?.get_engine()?; // holds no session: a stays idle
    cache.get(&b)?;
    cache.get(&c)?;

    assert!(!cache.contains(&a), "a was evicted");
    assert!(cache.contains(&b) && cache.contains(&c));
    assert_eq!(cache.len(), 2);
    let stats = engine_a.get_stats();
    assert!(
        is_session_closed(&stats),
        "a's session is closed: {stats:?}"
    );
    Ok(())
}

/// The order is last use, not first open: a re-used after b makes b the one closed.
#[test]
#[serial]
fn eviction_follows_last_use() -> SzResult<()> {
    let env = environment()?;
    let [a, b, c] = repositories("last-use")?;
    let (cache, _) = cache(&env, NEVER_IDLE);
    cache.get(&a)?;
    cache.get(&b)?;
    cache.get(&a)?;
    cache.get(&c)?;

    assert!(cache.contains(&a) && cache.contains(&c));
    assert!(!cache.contains(&b), "b was the least recently used");
    Ok(())
}

/// At the cap with every session held, a get for another repository returns SessionCapReached
/// (SENZ9819) and closes nothing.
#[test]
#[serial]
fn all_busy_returns_cap_reached() -> SzResult<()> {
    let env = environment()?;
    let [a, b, c] = repositories("busy")?;
    let (cache, _) = cache(&env, NEVER_IDLE);
    let held_a = cache.get(&a)?;
    let held_b = cache.get(&b)?;

    let refused = cache.get(&c);
    assert!(
        matches!(&refused, Err(SzError::SessionCapReached(_)))
            && refused.as_ref().err().and_then(SzError::error_code) == Some(9819),
        "{refused:?}"
    );
    assert!(!cache.contains(&c));
    for held in [&held_a, &held_b] {
        held.get_config_manager()?.get_default_config_id()?; // still open
        assert!(cache.contains(held.name()));
    }
    Ok(())
}

/// A session in a call is busy even when nobody holds its `Arc` (`get(r)?.get_engine()?`): at
/// the cap it is never the one closed; with the other session held, the get is refused.
#[test]
#[serial]
fn a_session_in_a_call_is_busy() -> SzResult<()> {
    let env = environment()?;
    let [a, b, c] = repositories("in-call")?;
    let (cache, _) = cache(&env, NEVER_IDLE);
    let engine_a = engine_of(&env, &cache, &a)?;

    with_call_held(&env, engine_a.as_ref(), || {
        let held_b = cache.get(&b)?;
        let refused = cache.get(&c);
        assert!(
            matches!(&refused, Err(SzError::SessionCapReached(_))),
            "a is in a call and b is held: {refused:?}"
        );
        drop(held_b);
        cache.get(&c)?;
        assert!(cache.contains(&a), "a, in a call, was not evicted");
        assert!(!cache.contains(&b) && cache.contains(&c), "b, idle, was");
        Ok(())
    })?;
    engine_a.get_stats()?; // a's session is still open
    Ok(())
}

/// A get of a repository whose shed session is still in a call fails fast (no close timeout per
/// request, however many ask at once), and so does `trim_idle`; once the call returns, the next
/// get closes the old session and opens a new one.
#[test]
#[serial]
fn retired_repository_fails_fast() -> SzResult<()> {
    let env = environment()?;
    let [a, ..] = repositories("fail-fast")?;
    let getters = number("concurrent_getters")? as usize;
    let close_timeout = close_timeout()?;
    let (cache, opens) = cache(&env, Duration::ZERO);
    let engine_a = engine_of(&env, &cache, &a)?;

    with_call_held(&env, engine_a.as_ref(), || {
        cache.invalidate(&a)?; // in a call: shed, not closed
        assert!(!cache.contains(&a));

        let start = Instant::now();
        let start_line = Barrier::new(getters);
        let results: Vec<_> = thread::scope(|scope| {
            let handles: Vec<_> = (0..getters)
                .map(|_| {
                    scope.spawn(|| {
                        start_line.wait();
                        cache.get(&a)
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().expect("getter thread"))
                .collect()
        });
        assert!(results.iter().all(is_close_pending), "{results:?}");
        assert_eq!(cache.trim_idle()?, 0, "the shed session is still in a call");
        let elapsed = start.elapsed();
        assert!(
            elapsed < close_timeout,
            "{getters} gets and a trim took {elapsed:?}: none may wait a close timeout"
        );
        Ok(())
    })?;

    let reopened = cache.get(&a)?;
    assert_eq!(opens.load(Ordering::SeqCst), 2, "a opened again");
    reopened.get_config_manager()?.get_default_config_id()?;
    assert!(
        is_session_closed(&engine_a.get_stats()),
        "the old one is closed"
    );
    Ok(())
}

/// Making room at the cap closes an idle session before a shed (retired) one.
#[test]
#[serial]
fn eviction_prefers_idle_over_retired() -> SzResult<()> {
    let env = environment()?;
    let [a, b, c] = repositories("idle-first")?;
    let (cache, opens) = cache(&env, NEVER_IDLE);
    let held_a = cache.get(&a)?;
    cache.invalidate(&a)?; // held: shed, not closed; it keeps its cap slot
    drop(held_a);
    cache.get(&b)?;

    cache.get(&c)?;
    assert!(!cache.contains(&b), "b, idle, made room");
    assert!(cache.contains(&c));
    // a is still retired, now free: its get closes it, then opens it in the slot that frees.
    cache.get(&a)?;
    assert!(cache.contains(&a) && cache.contains(&c));
    assert_eq!(opens.load(Ordering::SeqCst), 4, "a, b, c, then a again");
    Ok(())
}

/// `invalidate` closes a free session at once and forgets it: the next get opens a new one.
#[test]
#[serial]
fn invalidate_restarts_repository() -> SzResult<()> {
    let env = environment()?;
    let [a, b, ..] = repositories("invalidate")?;
    let (cache, opens) = cache(&env, NEVER_IDLE);
    let engine_a = cache.get(&a)?.get_engine()?;

    cache.invalidate(&a)?;
    assert!(cache.is_empty());
    assert!(is_session_closed(&engine_a.get_stats()), "closed at once");
    cache.invalidate(&b)?; // nothing to do

    cache
        .get(&a)?
        .get_config_manager()?
        .get_default_config_id()?;
    assert_eq!(opens.load(Ordering::SeqCst), 2, "a opened again");
    Ok(())
}

/// A directory for this process's SQLite repositories, removed on drop.
struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new(test: &str) -> SzResult<Self> {
        let path =
            std::env::temp_dir().join(format!("sz-session-cache-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path)
            .map_err(|e| SzError::bad_input(format!("{}: {e}", path.display())))?;
        Ok(Self(path))
    }

    fn db(&self, repository: &str) -> PathBuf {
        self.0.join(format!("{repository}.db"))
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Runs the `sqlite3` CLI on `db` with `sql` on stdin.
fn sqlite3(db: &Path, sql: &str) -> SzResult<()> {
    use std::io::Write;
    let fail =
        |e: &dyn std::fmt::Display| SzError::bad_input(format!("sqlite3 {}: {e}", db.display()));
    let mut child = Command::new("sqlite3")
        .arg(db)
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| fail(&e))?;
    child
        .stdin
        .take()
        .ok_or_else(|| fail(&"no stdin"))?
        .write_all(sql.as_bytes())
        .map_err(|e| fail(&e))?;
    let status = child.wait().map_err(|e| fail(&e))?;
    status.success().then_some(()).ok_or_else(|| fail(&status))
}

/// A new SQLite repository at `db`: the product schema, applied with the `sqlite3` CLI.
fn create_sqlite_repository(db: &Path) -> SzResult<()> {
    let resources = runtime_settings()?["PIPELINE"]["RESOURCEPATH"]
        .as_str()
        .map(PathBuf::from)
        .ok_or_else(|| SzError::bad_input("runtime settings: PIPELINE.RESOURCEPATH"))?;
    let schema = resources.join(text("sqlite_schema")?);
    let ddl = std::fs::read_to_string(&schema)
        .map_err(|e| SzError::bad_input(format!("{}: {e}", schema.display())))?;
    sqlite3(db, &ddl)
}

/// `target` now holds a copy of `source`'s database, as a failover to the wrong database would
/// show it (G2 `repointSqliteFile`): connections opened from now on reach the copy.
fn repoint_sqlite_file(source: &Path, target: &Path) -> SzResult<()> {
    let snapshot = target.with_extension("swap");
    sqlite3(source, &format!("VACUUM INTO '{}';", snapshot.display()))?;
    std::fs::rename(&snapshot, target)
        .map_err(|e| SzError::bad_input(format!("{}: {e}", target.display())))?;
    for suffix in ["db-wal", "db-shm"] {
        let _ = std::fs::remove_file(target.with_extension(suffix));
    }
    Ok(())
}

/// A real fault: a's SQLite file is swapped for b's, so a's next connection finds another
/// repository ID (SENZ9825) and the session is faulted (SENZ9824 on every later call). The SDK
/// marks it; a get while it is still held fails fast, and the next get after that restarts it.
#[test]
#[serial]
fn faulted_session_restarts() -> SzResult<()> {
    let env = environment()?;
    let [a, b, ..] = repositories("faulted")?;
    let dir = ScratchDir::new("faulted")?;
    for repository in [&a, &b] {
        create_sqlite_repository(&dir.db(repository))?;
    }
    let root = dir.0.clone();
    let (cache, opens) = cache_with(&env, NEVER_IDLE, move |repository| {
        let db = root.join(format!("{repository}.db"));
        Ok(serde_json::json!({ "SQL": { "CONNECTION": format!("sqlite3://na:na@{}", db.display()) } })
            .to_string())
    });
    engine_of(&env, &cache, &b)?;
    cache.invalidate(&b)?; // closed: its file is consistent
    let session_a = cache.get(&a)?;
    bootstrap(&env, &session_a)?;
    let engine_a = session_a.get_engine()?;
    let (data_source, record_id) = (text("probe_data_source")?, text("probe_record_id")?);
    engine_a.add_record(
        &data_source,
        &record_id,
        &data()?["probe_record"].to_string(),
        None,
    )?;

    repoint_sqlite_file(&dir.db(&b), &dir.db(&a))?;
    // A thread the session has not served opens new connections: they reach b's file.
    let seen = thread::scope(|scope| {
        scope
            .spawn(|| {
                let first = engine_a.get_record(&data_source, &record_id, None);
                (first, engine_a.get_record(&data_source, &record_id, None))
            })
            .join()
            .expect("caller thread")
    });
    assert!(
        seen.0.is_err(),
        "a call on the swapped database: {:?}",
        seen.0
    );
    assert!(
        matches!(seen.1, Err(SzError::SessionFaulted(_))),
        "{:?}",
        seen.1
    );
    assert!(session_a.is_faulted(), "the SDK marked the fault");

    assert!(
        is_close_pending(&cache.get(&a)),
        "held: shed, not yet closed"
    );
    assert!(!cache.contains(&a));
    drop(session_a);
    let restarted = cache.get(&a)?;
    assert!(!restarted.is_faulted());
    restarted.get_config_manager()?.get_default_config_id()?;
    assert_eq!(opens.load(Ordering::SeqCst), 3, "b once, a twice");
    assert!(
        is_session_closed(&engine_a.get_stats()),
        "the faulted one is closed"
    );
    drop(restarted);
    drop(cache);
    Ok(())
}

/// Many threads getting one repository at once open it once and share the session; none sees
/// the engine's same-repository refusal (SENZ9826).
#[test]
#[serial]
fn concurrent_gets_open_once() -> SzResult<()> {
    let env = environment()?;
    let [a, ..] = repositories("concurrent")?;
    let getters = number("concurrent_getters")? as usize;
    let (cache, opens) = cache(&env, NEVER_IDLE);
    let start = Barrier::new(getters);

    let sessions = thread::scope(|scope| {
        let handles: Vec<_> = (0..getters)
            .map(|_| {
                scope.spawn(|| {
                    start.wait();
                    cache.get(&a)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().expect("getter thread"))
            .collect::<SzResult<Vec<_>>>()
    })?;

    assert_eq!(opens.load(Ordering::SeqCst), 1, "opened once");
    assert!(sessions.iter().all(|s| Arc::ptr_eq(s, &sessions[0])));
    Ok(())
}

/// `trim_idle` closes the sessions idle past the limit and keeps the held and recently used
/// ones.
#[test]
#[serial]
fn trim_idle_closes_only_idle_sessions() -> SzResult<()> {
    let env = environment()?;
    let [a, b, ..] = repositories("trim")?;
    let idle = Duration::from_millis(number("trim_idle_ms")?);
    let (cache, _) = cache(&env, idle);
    let engine_a = cache.get(&a)?.get_engine()?;
    let held_b = cache.get(&b)?;

    assert_eq!(cache.trim_idle()?, 0, "nothing is idle past the limit yet");
    thread::sleep(idle * 2);
    assert_eq!(cache.trim_idle()?, 1, "a only: b is held");

    assert!(!cache.contains(&a) && cache.contains(&b));
    assert!(is_session_closed(&engine_a.get_stats()));
    held_b.get_config_manager()?.get_default_config_id()?; // still open
    Ok(())
}

/// A settings-provider failure is the get's error and leaves no slot behind: the next get asks
/// again instead of waiting on a dead open.
#[test]
#[serial]
fn failed_open_leaves_no_slot() -> SzResult<()> {
    let env = environment()?;
    let failing = text("failing_repository")?;
    let refused = failing.clone();
    let (cache, opens) = cache_with(&env, NEVER_IDLE, move |repository| {
        if repository == refused {
            return Err(SzError::bad_input(format!("no settings for {repository}")));
        }
        Ok(test_repo_settings(repository))
    });
    for _ in 0..2 {
        let result = cache.get(&failing);
        assert!(matches!(result, Err(SzError::BadInput(_))), "{result:?}");
    }
    assert_eq!(opens.load(Ordering::SeqCst), 2, "asked again");
    assert!(cache.is_empty());
    Ok(())
}

/// After the environment's destroy, get fails with EnvironmentDestroyed instead of handing out a
/// closed session.
#[test]
#[serial]
fn get_after_destroy_fails() -> SzResult<()> {
    let env = environment()?;
    let [a, ..] = repositories("destroyed")?;
    let (cache, _) = cache(&env, NEVER_IDLE);
    cache.get(&a)?;
    env.destroy()?;
    let result = cache.get(&a);
    assert!(
        matches!(result, Err(SzError::EnvironmentDestroyed(_))),
        "{result:?}"
    );
    Ok(())
}

#[test]
fn session_cache_is_send_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<SzSessionCache>();
}

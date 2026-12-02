//! v5 F3: `SzSessionCache` opens sessions on demand, reuses them, sheds idle ones, and at the
//! session cap closes the least-recently-used idle session to make room.
//!
//! Its own test binary: the session cap (`PIPELINE.MAX_CONCURRENT_SESSIONS`) and the close timeout
//! (`PIPELINE.SESSION_CLOSE_TIMEOUT_MS`) are runtime settings, fixed for the life of the process.
//! Real engine, in-memory (`internal://`) repositories, one per name. Test data:
//! `tests/data/session_cache.json`.

use serde_json::Value;
use serial_test::serial;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex, mpsc};
use std::thread;
use std::time::Duration;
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

/// The process's environment: the detected runtime settings plus the test data's
/// `runtime_settings` (session cap 2, short close timeout).
fn environment() -> SzResult<Arc<SzEnvironmentCore>> {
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
    SzEnvironmentCore::get_instance("sz-session-cache", &settings.to_string(), false)
}

/// The test data's repository names, prefixed with the test's name so each test has its own.
fn repositories(test: &str) -> SzResult<Vec<String>> {
    data()?["repositories"]
        .as_array()
        .ok_or_else(|| SzError::bad_input("session_cache.json: repositories"))?
        .iter()
        .map(|name| {
            name.as_str()
                .map(|name| format!("{test}-{name}"))
                .ok_or_else(|| SzError::bad_input("session_cache.json: repository name"))
        })
        .collect()
}

/// A cache over in-memory repositories, and the count of settings-provider calls (one per open).
fn cache(env: &Arc<SzEnvironmentCore>, idle: Duration) -> (SzSessionCache, Arc<AtomicUsize>) {
    let opens = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&opens);
    let cache = SzSessionCache::new(
        Arc::clone(env),
        move |repository: &str| {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(test_repo_settings(repository))
        },
        idle,
    );
    (cache, opens)
}

/// The idle limit of the trim tests.
fn trim_idle() -> SzResult<Duration> {
    Ok(Duration::from_millis(number("trim_idle_ms")?))
}

/// An idle limit no test reaches.
const NEVER_IDLE: Duration = Duration::from_secs(3600);

fn is_session_closed<T: std::fmt::Debug>(result: &SzResult<T>) -> bool {
    matches!(result, Err(SzError::SessionClosed(_)))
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

/// Two gets of one repository open it once, on the first get, and return the same session.
#[test]
#[serial]
fn opens_lazily_and_reuses() -> SzResult<()> {
    let env = environment()?;
    let [a, ..] = &repositories("lazy")?[..] else {
        return Err(SzError::bad_input("session_cache.json: no repositories"));
    };
    let (cache, opens) = cache(&env, NEVER_IDLE);
    assert!(cache.is_empty());
    assert_eq!(opens.load(Ordering::SeqCst), 0, "new() opens nothing");

    let first = cache.get(a)?;
    let second = cache.get(a)?;
    assert!(Arc::ptr_eq(&first, &second), "the same session");
    assert_eq!(opens.load(Ordering::SeqCst), 1, "opened once");
    assert_eq!(first.name(), a.as_str());
    assert_eq!(cache.len(), 1);
    assert!(cache.contains(a));
    Ok(())
}

/// With a cap of 2, getting a, b and c (none held) closes a, the least recently used.
#[test]
#[serial]
fn evicts_lru_idle_at_cap() -> SzResult<()> {
    let env = environment()?;
    let [a, b, c] = &repositories("evict")?[..] else {
        return Err(SzError::bad_input("session_cache.json: three repositories"));
    };
    let (cache, _) = cache(&env, NEVER_IDLE);
    let engine_a = cache.get(a)?.get_engine()?; // holds no session: a stays idle
    cache.get(b)?;
    cache.get(c)?;

    assert!(!cache.contains(a), "a was evicted");
    assert!(cache.contains(b) && cache.contains(c));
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
    let [a, b, c] = &repositories("last-use")?[..] else {
        return Err(SzError::bad_input("session_cache.json: three repositories"));
    };
    let (cache, _) = cache(&env, NEVER_IDLE);
    cache.get(a)?;
    cache.get(b)?;
    cache.get(a)?;
    cache.get(c)?;

    assert!(cache.contains(a) && cache.contains(c));
    assert!(!cache.contains(b), "b was the least recently used");
    Ok(())
}

/// At the cap with every session held, a get for another repository returns SessionCapReached
/// (SENZ9819) and closes nothing.
#[test]
#[serial]
fn all_busy_returns_cap_reached() -> SzResult<()> {
    let env = environment()?;
    let [a, b, c] = &repositories("busy")?[..] else {
        return Err(SzError::bad_input("session_cache.json: three repositories"));
    };
    let (cache, _) = cache(&env, NEVER_IDLE);
    let held_a = cache.get(a)?;
    let held_b = cache.get(b)?;

    let refused = cache.get(c);
    assert!(
        matches!(&refused, Err(SzError::SessionCapReached(_)))
            && refused.as_ref().err().and_then(SzError::error_code) == Some(9819),
        "{refused:?}"
    );
    assert!(!cache.contains(c));
    for held in [&held_a, &held_b] {
        held.get_config_manager()?.get_default_config_id()?; // still open
        assert!(cache.contains(held.name()));
    }
    Ok(())
}

/// Many threads getting one repository at once open it once and share the session; none sees
/// the engine's same-repository refusal (SENZ9826).
#[test]
#[serial]
fn concurrent_gets_open_once() -> SzResult<()> {
    let env = environment()?;
    let [a, ..] = &repositories("concurrent")?[..] else {
        return Err(SzError::bad_input("session_cache.json: no repositories"));
    };
    let getters = number("concurrent_getters")? as usize;
    let (cache, opens) = cache(&env, NEVER_IDLE);
    let start = Barrier::new(getters);

    let sessions = thread::scope(|scope| {
        let handles: Vec<_> = (0..getters)
            .map(|_| {
                scope.spawn(|| {
                    start.wait();
                    cache.get(a)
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
    let [a, b, ..] = &repositories("trim")?[..] else {
        return Err(SzError::bad_input("session_cache.json: two repositories"));
    };
    let idle = trim_idle()?;
    let (cache, _) = cache(&env, idle);
    let engine_a = cache.get(a)?.get_engine()?;
    let held_b = cache.get(b)?;

    assert_eq!(cache.trim_idle()?, 0, "nothing is idle past the limit yet");
    thread::sleep(idle * 2);
    assert_eq!(cache.trim_idle()?, 1, "a only: b is held");

    assert!(!cache.contains(a) && cache.contains(b));
    assert!(is_session_closed(&engine_a.get_stats()));
    held_b.get_config_manager()?.get_default_config_id()?; // still open
    Ok(())
}

/// A close that times out with a call in flight (SENZ9833) leaves the session draining: it keeps
/// its slot and its repository, is never handed out, and the cache closes it again on a later
/// pass: a get of its repository, or making room at the cap.
#[test]
#[serial]
fn timed_out_close_drains_and_retries() -> SzResult<()> {
    let env = environment()?;
    let [a, b, c] = &repositories("drain")?[..] else {
        return Err(SzError::bad_input("session_cache.json: three repositories"));
    };
    let idle = trim_idle()?;
    let hold_limit = Duration::from_secs(number("hold_limit_secs")?);
    let probe = data()?["probe_record"].to_string();
    let (data_source, record_id) = (text("probe_data_source")?, text("probe_record_id")?);
    let (cache, _) = cache(&env, idle);
    let engine = {
        let session = cache.get(a)?;
        bootstrap(&env, &session)?;
        session.get_engine()?
    };
    let logging = env.get_logging()?;
    let previous = logging.get_default_log_level()?;
    logging.set_default_output(SzLogOutput::Null)?;
    logging.set_default_log_level(SzLogLevel::Trace)?;

    let (held_tx, held_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let outcome = thread::scope(|scope| -> SzResult<()> {
        // A call on a's session, held in flight inside its own thread's log callback.
        let holder = scope.spawn(|| -> SzResult<()> {
            let held = Mutex::new(Some((held_tx, release_rx)));
            let registration = logging.register_thread_local(SzLogLevel::Trace, move |_| {
                if let Some((held, release)) = held.lock().unwrap().take() {
                    let _ = held.send(());
                    let _ = release.recv_timeout(hold_limit);
                }
            })?;
            // Its outcome is not under test: the session is closing under it.
            let _ = engine.add_record(&data_source, &record_id, &probe, None);
            drop(registration);
            Ok(())
        });
        held_rx
            .recv_timeout(hold_limit)
            .expect("the held call logged nothing on its thread");

        thread::sleep(idle * 2);
        assert_eq!(cache.trim_idle()?, 0, "a's close timed out: not closed");
        assert!(!cache.contains(a), "a draining session is not handed out");

        let retried = cache.get(a);
        assert!(
            matches!(&retried, Err(SzError::Retryable(_)))
                && retried.as_ref().err().and_then(SzError::error_code) == Some(9833),
            "a get of a draining repository retries its close: {retried:?}"
        );

        // a still holds its slot: b fills the cap, and c makes room by closing b (a's close
        // times out again).
        cache.get(b)?;
        cache.get(c)?;
        assert!(!cache.contains(b) && cache.contains(c));

        release_tx.send(()).expect("release the held call");
        holder.join().expect("holder thread")?;
        // The call returned: a's close completes, and a opens again.
        let reopened = cache.get(a)?;
        assert!(cache.contains(a));
        assert_eq!(reopened.name(), a.as_str());
        Ok(())
    });
    logging.set_default_log_level(previous)?;
    logging.set_default_output(SzLogOutput::Stderr)?;
    outcome
}

#[test]
fn session_cache_is_send_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<SzSessionCache>();
}

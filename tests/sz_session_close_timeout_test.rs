//! A close that times out with a call still in flight (SENZ9833) returns the session, still open
//! and faulted, so the close can be retried once the call returns: nothing else closes it.
//!
//! Its own test binary: `PIPELINE.SESSION_CLOSE_TIMEOUT_MS` is a runtime setting, fixed for the
//! life of the process.

use std::sync::mpsc;
use std::thread;
use std::time::Duration;
use sz_rust_sdk::helpers::ExampleEnvironment;
use sz_rust_sdk::prelude::*;

/// The close timeout this process runs with: short, so the timed-out close returns fast.
const CLOSE_TIMEOUT_MS: &str = "1000";

/// How long the held call waits to be released before it gives up (a test failure, not a hang).
const HOLD_LIMIT: Duration = Duration::from_secs(60);

#[test]
fn a_timed_out_close_returns_the_session_for_a_retry() -> SzResult<()> {
    let mut settings: serde_json::Value =
        serde_json::from_str(&ExampleEnvironment::runtime_settings()?)
            .map_err(|e| SzError::configuration(e.to_string()))?;
    settings["PIPELINE"]["SESSION_CLOSE_TIMEOUT_MS"] = CLOSE_TIMEOUT_MS.into();
    let env = SzEnvironmentCore::get_instance("sz-close-timeout", &settings.to_string(), false)?;
    let session =
        ExampleEnvironment::open_session_with_data_sources(&env, "sz_close_timeout", &["TEST"])?;
    let engine = session.get_engine()?;
    let logging = env.get_logging()?;
    let previous = logging.get_default_log_level()?;
    logging.set_default_log_level(SzLogLevel::Trace)?;

    let (held_tx, held_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let retried = thread::scope(|scope| -> SzResult<_> {
        // A call on the session, held in flight inside its own thread's log callback.
        let holder = scope.spawn(|| -> SzResult<()> {
            let held = std::sync::Mutex::new(Some((held_tx, release_rx)));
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

        let err = session
            .close()
            .expect_err("closed with a call still in flight");
        assert!(
            matches!(err.error(), SzError::Retryable(_)) && err.error().error_code() == Some(9833),
            "{:?}",
            err.error()
        );
        let session = err
            .into_session()
            .expect("SENZ9833 leaves the session open and returns it");

        release_tx.send(()).expect("release the held call");
        holder.join().expect("holder thread")?;
        Ok(session.close())
    })?;
    logging.set_default_log_level(previous)?;

    assert!(
        retried.is_ok(),
        "the retried close: {:?}",
        retried.err().map(|e| e.into_parts().0)
    );
    ExampleEnvironment::cleanup(env)
}

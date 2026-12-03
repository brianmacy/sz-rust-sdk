//! Regression test for issue #25, in v5 form: a failed native init must be observed by *every*
//! thread, and must leave nothing behind.
//!
//! v5 initializes the environment eagerly in `get_instance` and stores the instance only on
//! success, so a failure cannot be cached as a half-initialized environment: every caller runs
//! (and fails) `SzEnvironment_init` itself, and gets the native error with its code.
//!
//! The settings put a session group (`SQL`) into the runtime settings, which `SzEnvironment_init`
//! refuses (SENZ9810) without any I/O. This lives in its own test binary so no environment is up
//! in the process when it runs.

use serial_test::serial;
use std::thread;

use sz_rust_sdk::helpers::{ExampleEnvironment, test_repo_settings};
use sz_rust_sdk::prelude::*;

const WORKER_COUNT: usize = 8;

/// The SENZ code of a settings group in the wrong tier (szerrors.json `EAS_ERR_SETTINGS_WRONG_TIER`).
const WRONG_TIER: i64 = 9810;

#[test]
#[serial]
fn test_failed_init_is_seen_by_all_threads() {
    // Valid JSON, but `SQL` is a session group: the runtime init refuses it.
    let bad_runtime = r#"{"SQL":{"CONNECTION":"bogus://not-a-real-backend"}}"#;

    let handles: Vec<_> = (0..WORKER_COUNT)
        .map(|_| {
            thread::spawn(move || {
                SzEnvironmentCore::get_instance("sz-rust-sdk-init-failure-test", bad_runtime, false)
                    .map(|_| ())
            })
        })
        .collect();

    let results: Vec<SzResult<()>> = handles
        .into_iter()
        .map(|h| h.join().expect("worker thread should not panic"))
        .collect();

    for (i, result) in results.iter().enumerate() {
        let error = result
            .as_ref()
            .expect_err("every worker must observe the init failure");
        assert_eq!(error.error_code(), Some(WRONG_TIER), "worker {i}: {error}");
        assert_eq!(
            error.component(),
            Some(SzComponent::Environment),
            "worker {i}: {error}"
        );
        assert!(
            matches!(error, SzError::Configuration(_)),
            "worker {i}: {error}"
        );
    }
    assert!(
        SzEnvironmentCore::try_get_instance().is_none(),
        "a failed init stored an environment"
    );
}

/// A failed native init clears this thread's lifecycle mark (the SDK's guard against a log
/// callback re-entering init or destroy): the same thread's next init is not refused as a
/// re-entry (`CloseInCall`, SENZ9820), and neither is its destroy.
#[test]
#[serial]
fn test_failed_init_leaves_the_thread_free_for_the_next_lifecycle_call() -> SzResult<()> {
    let bad_runtime = r#"{"SQL":{"CONNECTION":"bogus://not-a-real-backend"}}"#;
    let error = SzEnvironmentCore::get_instance("sz-rust-sdk-init-mark-test", bad_runtime, false)
        .map(|_| ())
        .expect_err("a session group in the runtime settings is refused");
    assert_eq!(error.error_code(), Some(WRONG_TIER), "{error}");

    let env = ExampleEnvironment::initialize("sz-rust-sdk-init-mark-test")?;
    ExampleEnvironment::cleanup(env)
}

/// A session with a runtime group in its settings is refused by every `open`, with the native
/// error: nothing is cached between attempts.
#[test]
#[serial]
fn test_failed_session_open_keeps_native_error() -> SzResult<()> {
    let env = ExampleEnvironment::initialize("sz-rust-sdk-session-open-failure-test")?;
    // PIPELINE is a runtime group: it does not belong in a session's settings.
    let mut bad: serde_json::Value = serde_json::from_str(&test_repo_settings("bad-tier"))?;
    let runtime: serde_json::Value = serde_json::from_str(env.get_ini_params())?;
    bad["PIPELINE"] = runtime["PIPELINE"].clone();
    for attempt in 0..2 {
        let error = env
            .session_builder()
            .name("bad-tier")
            .settings(&bad.to_string())
            .open()
            .expect_err("a runtime group in the session settings must be refused");
        assert_eq!(
            error.error_code(),
            Some(WRONG_TIER),
            "attempt {attempt}: {error}"
        );
        assert_eq!(error.component(), Some(SzComponent::Session), "{error}");
    }
    ExampleEnvironment::cleanup(env)
}

/// Settings that cannot become a C string (interior NUL) are reported as `StringConversion` by
/// every call.
#[test]
#[serial]
fn test_invalid_settings_string_is_string_conversion() {
    for attempt in 0..2 {
        match SzEnvironmentCore::get_instance("sz-rust-sdk-nul-settings-test", "{\0}", false) {
            Err(SzError::StringConversion(_)) => {}
            Err(other) => panic!("attempt {attempt}: expected StringConversion, got: {other}"),
            Ok(_) => panic!("attempt {attempt}: settings with a NUL must be rejected"),
        }
    }
}

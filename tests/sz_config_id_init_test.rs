//! Explicit configuration IDs and reinitialize, per session (v5), against the real engine (no
//! mocks).
//!
//! In v5 the config ID belongs to the session, not the environment:
//! - `session_builder().config_id(X)` opens the session with `SzSession_openWithConfigID`.
//! - `reinitialize(X)` switches one session in place; other sessions are unaffected.
//! - The diagnostic and config manager share their session, so there is no separate diagnostic
//!   init or reinit to keep in step.
//!
//! Every test uses its own `internal://` repositories.

use serial_test::serial;
use sz_rust_sdk::helpers::{ExampleEnvironment, test_repo_settings};
use sz_rust_sdk::prelude::*;

/// Data source that exists only in the alternate (non-default) configuration.
const ALT_DATA_SOURCE: &str = "CFGID_ALT";

/// A configuration ID no datastore has registered.
const UNREGISTERED_CONFIG_ID: ConfigId = 1_234_567;

/// Registers the default configuration plus `ALT_DATA_SOURCE` as a new, non-default
/// configuration of `session`'s repository.
fn register_alt_config(session: &SzSessionCore) -> SzResult<ConfigId> {
    let config_mgr = session.get_config_manager()?;
    let config = config_mgr.create_config_from_id(config_mgr.get_default_config_id()?)?;
    config.register_data_source(ALT_DATA_SOURCE)?;
    config_mgr.register_config(&config.export()?, Some("Alternate configuration"))
}

/// Adds one record under `ALT_DATA_SOURCE` and reads it back.
fn add_and_verify_alt_record(session: &SzSessionCore, record_id: &str) -> SzResult<()> {
    let engine = session.get_engine()?;
    engine.add_record(
        ALT_DATA_SOURCE,
        record_id,
        r#"{"NAME_FULL": "Robert Smith", "PHONE_NUMBER": "702-555-0100"}"#,
        None,
    )?;
    let record = engine.get_record(ALT_DATA_SOURCE, record_id, None)?;
    if !record.contains(record_id) {
        return Err(SzError::bad_input(format!(
            "Record {ALT_DATA_SOURCE}/{record_id} was added but get_record returned: {record}"
        )));
    }
    Ok(())
}

/// `config_id(X)` opens the session with configuration X, not the repository default: the
/// active config is X, X's extra data source works, and the default is unchanged.
#[test]
#[serial]
fn test_session_config_id_runs_that_config() -> SzResult<()> {
    let env = ExampleEnvironment::initialize("sz-config-id-explicit")?;
    let first = ExampleEnvironment::open_session(&env, "sz-config-id-explicit")?;
    let default_id = first.get_config_manager()?.get_default_config_id()?;
    let alt_id = register_alt_config(&first)?;
    assert_ne!(default_id, alt_id, "alternate must differ from the default");
    first.close()?;

    let session = env
        .session_builder()
        .name("sz-config-id-explicit")
        .settings(&test_repo_settings("sz-config-id-explicit"))
        .config_id(alt_id)
        .open()?;
    assert_eq!(
        session.get_active_config_id()?,
        alt_id,
        "the session must run the builder's config ID, not the default {default_id}"
    );
    assert_eq!(
        session.get_config_manager()?.get_default_config_id()?,
        default_id
    );
    add_and_verify_alt_record(&session, "CFGID-1")?;
    session.close()?;
    ExampleEnvironment::cleanup(env)
}

/// An unregistered config ID fails the open with its native code, every time: nothing is cached.
#[test]
#[serial]
fn test_unregistered_config_id_keeps_native_error() -> SzResult<()> {
    let env = ExampleEnvironment::initialize("sz-config-id-unregistered")?;
    ExampleEnvironment::open_session(&env, "sz-config-id-unregistered")?.close()?;
    let mut codes = Vec::new();
    for attempt in 0..2 {
        let error = env
            .session_builder()
            .name("sz-config-id-unregistered")
            .settings(&test_repo_settings("sz-config-id-unregistered"))
            .config_id(UNREGISTERED_CONFIG_ID)
            .open()
            .expect_err("an unregistered config ID must fail the open");
        assert!(
            error.error_code().is_some(),
            "attempt {attempt}: expected a native error code, got: {error}"
        );
        assert_eq!(error.component(), Some(SzComponent::Session), "{error}");
        codes.push((error.error_code(), error.hierarchy()));
    }
    assert_eq!(codes[0], codes[1], "the same failure each time");
    ExampleEnvironment::cleanup(env)
}

/// `reinitialize(X)` switches the session to X in place; its diagnostic (which shares the session)
/// keeps working, and X's extra data source loads.
#[test]
#[serial]
fn test_reinitialize_switches_session_config() -> SzResult<()> {
    let env = ExampleEnvironment::initialize("sz-config-id-reinit")?;
    let session = ExampleEnvironment::open_session(&env, "sz-config-id-reinit")?;
    let diagnostic = session.get_diagnostic()?;
    diagnostic.get_repository_info()?;
    let alt_id = register_alt_config(&session)?;

    session.reinitialize(alt_id)?;
    assert_eq!(session.get_active_config_id()?, alt_id);
    add_and_verify_alt_record(&session, "CFGID-2")?;
    diagnostic.get_repository_info()?;
    session.close()?;
    ExampleEnvironment::cleanup(env)
}

/// A failed `reinitialize` (an unregistered config ID) returns the native error and leaves the
/// session on the config it ran before, still usable.
#[test]
#[serial]
fn test_failed_reinitialize_keeps_active_config() -> SzResult<()> {
    let env = ExampleEnvironment::initialize("sz-config-id-failed-reinit")?;
    let session = ExampleEnvironment::open_session(&env, "sz-config-id-failed-reinit")?;
    let before = session.get_active_config_id()?;
    let error = session
        .reinitialize(UNREGISTERED_CONFIG_ID)
        .expect_err("an unregistered config ID must fail the reinit");
    assert!(error.error_code().is_some(), "native error: {error}");
    assert_eq!(
        session.get_active_config_id()?,
        before,
        "the active config changed"
    );
    session.get_engine()?.add_record(
        "TEST",
        "CFGID-FAILED-REINIT",
        r#"{"NAME_FULL": "Robert Smith"}"#,
        None,
    )?;
    session.close()?;
    ExampleEnvironment::cleanup(env)
}

/// Reinitializing one session leaves every other session on its own config.
#[test]
#[serial]
fn test_reinitialize_is_per_session() -> SzResult<()> {
    let env = ExampleEnvironment::initialize("sz-config-id-per-session")?;
    let a = ExampleEnvironment::open_session(&env, "sz-config-id-per-session-a")?;
    let b = ExampleEnvironment::open_session(&env, "sz-config-id-per-session-b")?;
    let b_before = b.get_active_config_id()?;
    let alt_id = register_alt_config(&a)?;

    a.reinitialize(alt_id)?;
    assert_eq!(a.get_active_config_id()?, alt_id);
    assert_eq!(b.get_active_config_id()?, b_before, "B followed A's reinit");
    let refused = b.get_engine()?.add_record(
        ALT_DATA_SOURCE,
        "CFGID-3",
        r#"{"NAME_FULL": "Robert Smith"}"#,
        None,
    );
    assert!(
        matches!(refused, Err(SzError::UnknownDataSource(_))),
        "B loaded a data source only A's new config has: {refused:?}"
    );
    a.close()?;
    b.close()?;
    ExampleEnvironment::cleanup(env)
}

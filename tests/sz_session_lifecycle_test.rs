//! v5 session lifecycle: destroy, close, drop, re-init, snapshots and log callbacks (spec §5 and the
//! lifecycle conformance suite). Real libSz, `internal://` repositories, data in
//! `tests/data/sessions.json`.

mod common;

use serde_json::Value;
use serial_test::serial;
use std::io::{BufRead, BufReader, Write};
use std::sync::{Arc, Mutex};
use sz_rust_sdk::helpers::{ExampleEnvironment, test_repo_settings};
use sz_rust_sdk::prelude::*;

/// Adds the probe record of the test data through `engine`.
fn add_probe(engine: &dyn SzEngine) -> SzResult<String> {
    let probe = common::session_data()?;
    engine.add_record(
        probe["probe_data_source"].as_str().unwrap_or_default(),
        probe["probe_record_id"].as_str().unwrap_or_default(),
        &probe["probe_record"].to_string(),
        None,
    )
}

fn is_session_closed<T: std::fmt::Debug>(result: &SzResult<T>) -> bool {
    matches!(result, Err(SzError::SessionClosed(_)))
}

/// Conformance 6: `destroy` runs whatever the `Arc` strong count (a live clone does not stop it),
/// and closes every open session: their engines, config managers and diagnostics then fail with
/// `SessionClosed`, and dropping the sessions afterwards is harmless.
#[test]
#[serial]
fn destroy_with_arc_clone_closes_sessions() -> SzResult<()> {
    let env = ExampleEnvironment::initialize("destroy-clone")?;
    let clone = Arc::clone(&env);
    let a = ExampleEnvironment::open_session(&env, "destroy-clone-a")?;
    let b = ExampleEnvironment::open_session(&env, "destroy-clone-b")?;
    let engine_a = a.get_engine()?;
    let config_manager_b = b.get_config_manager()?;
    let diagnostic_b = b.get_diagnostic()?;
    add_probe(engine_a.as_ref())?;

    env.destroy()?;
    assert!(clone.is_destroyed(), "the clone does not see the destroy");
    assert!(is_session_closed(&add_probe(engine_a.as_ref())));
    assert!(is_session_closed(&config_manager_b.get_default_config_id()));
    assert!(is_session_closed(&diagnostic_b.get_repository_info()));
    assert!(is_session_closed(&a.get_active_config_id()));
    let reopened = clone
        .session_builder()
        .name("destroy-clone-c")
        .settings(&test_repo_settings("destroy-clone-c"))
        .open();
    assert!(
        matches!(reopened, Err(SzError::EnvironmentDestroyed(_))),
        "a destroyed environment opened a session"
    );
    assert!(clone.get_product().is_err());
    drop(a);
    drop(b);
    // destroy is idempotent
    clone.destroy()?;
    Ok(())
}

/// Conformance 7: after a destroy, a re-init with different runtime settings fails (SENZ9814) and
/// leaves no environment behind; the original settings then succeed, and the drops of the old
/// session, engine and config are harmless.
#[test]
#[serial]
fn reinit_after_destroy_requires_same_runtime_settings() -> SzResult<()> {
    let env = ExampleEnvironment::initialize("reinit-after-destroy")?;
    let settings = env.get_ini_params().to_string();
    let session = ExampleEnvironment::open_session(&env, "reinit-after-destroy")?;
    let engine = session.get_engine()?;
    let config = env.create_config()?;
    env.destroy()?;

    let changed = common::session_data()?["mismatched_runtime_setting"].clone();
    let mut mismatched: Value = serde_json::from_str(&settings)?;
    mismatched[changed["group"].as_str().unwrap_or_default()]
        [changed["key"].as_str().unwrap_or_default()] = changed["value"].clone();
    let refused =
        SzEnvironmentCore::get_instance("reinit-mismatch", &mismatched.to_string(), false);
    assert!(
        matches!(&refused, Err(e) if e.error_code() == Some(9814)),
        "{:?}",
        refused.as_ref().err()
    );
    assert!(SzEnvironmentCore::try_get_instance().is_none_or(|e| e.is_destroyed()));

    let again = SzEnvironmentCore::get_instance("reinit-after-destroy", &settings, false)?;
    assert!(!again.is_destroyed());
    drop(config);
    drop(engine);
    drop(session);
    let fresh = ExampleEnvironment::open_session(&again, "reinit-after-destroy-2")?;
    add_probe(fresh.get_engine()?.as_ref())?;
    fresh.close()?;
    ExampleEnvironment::cleanup(again)
}

/// A second `get_instance` with other runtime settings is refused while the environment is up.
#[test]
#[serial]
fn get_instance_refuses_changed_runtime_settings() -> SzResult<()> {
    let env = ExampleEnvironment::initialize("changed-settings")?;
    let changed = common::session_data()?["mismatched_runtime_setting"].clone();
    let mut other: Value = serde_json::from_str(env.get_ini_params())?;
    other[changed["group"].as_str().unwrap_or_default()]
        [changed["key"].as_str().unwrap_or_default()] = changed["value"].clone();
    let refused = SzEnvironmentCore::get_instance("changed-settings", &other.to_string(), false);
    assert!(matches!(refused, Err(SzError::Configuration(_))));
    // The same settings, re-serialized in another key order, are the same runtime.
    let same: Value = serde_json::from_str(env.get_ini_params())?;
    let again = SzEnvironmentCore::get_instance("changed-settings", &same.to_string(), false)?;
    assert!(Arc::ptr_eq(&env, &again));
    drop(again);
    ExampleEnvironment::cleanup(env)
}

/// `close(self)` returns the native result. After the environment's destroy closed the session,
/// the native close reports `SessionClosed`; nothing is closed twice.
#[test]
#[serial]
fn explicit_close_returns_native_result() -> SzResult<()> {
    let env = ExampleEnvironment::initialize("explicit-close")?;
    let open = ExampleEnvironment::open_session(&env, "explicit-close")?;
    let engine = open.get_engine()?;
    open.close()?;
    assert!(is_session_closed(&add_probe(engine.as_ref())));

    let survivor = ExampleEnvironment::open_session(&env, "explicit-close-2")?;
    env.destroy()?;
    let after_destroy = survivor.close().map_err(SzError::from);
    assert!(is_session_closed(&after_destroy), "{after_destroy:?}");
    Ok(())
}

/// Conformance 10: a session dropped while its engine holds an open export: every later call on
/// the engine and the export fails with `SessionClosed`, and the slot and name are free again.
#[test]
#[serial]
fn drop_session_with_open_export() -> SzResult<()> {
    let env = ExampleEnvironment::initialize("drop-with-export")?;
    let session = ExampleEnvironment::open_session(&env, "drop-with-export")?;
    let engine = session.get_engine()?;
    add_probe(engine.as_ref())?;
    let export = engine.export_json_entity_report(None)?;
    drop(session);
    assert!(is_session_closed(&engine.fetch_next(export)));
    assert!(is_session_closed(&engine.close_export_report(export)));
    assert!(is_session_closed(&engine.count_redo_records()));
    let reopened = ExampleEnvironment::open_session(&env, "drop-with-export")?;
    assert!(
        engine.get_stats().is_err(),
        "the old engine reached the new session"
    );
    reopened.close()?;
    ExampleEnvironment::cleanup(env)
}

/// What the log callback of `close_and_drop_inside_log_callback` did.
#[derive(Default)]
struct CallbackProbe {
    session: Option<SzSessionCore>,
    close_result: Option<SzResult<()>>,
    fired_for: Option<String>,
}

/// Conformance 3: a session closed or dropped from inside a log callback fired by a call on that
/// session neither hangs nor closes under the call: the explicit close returns `CloseInCall`, the
/// drop records it, and the engine completes the deferred close when the call exits.
#[test]
#[serial]
fn close_and_drop_inside_log_callback() -> SzResult<()> {
    let env = ExampleEnvironment::initialize("close-in-callback")?;
    let logging = env.get_logging()?;
    let level: SzLogLevel = common::scalar("log_probe_level")?.parse()?;
    let previous = logging.get_effective_log_level()?;
    logging.set_default_output(SzLogOutput::Null)?; // the DEBUG lines go to the callback only

    for explicit in [true, false] {
        let name = format!("close-in-callback-{explicit}");
        let session = ExampleEnvironment::open_session(&env, &name)?;
        let engine = session.get_engine()?;
        engine.prime_engine()?;
        let probe = Arc::new(Mutex::new(CallbackProbe {
            session: Some(session),
            ..CallbackProbe::default()
        }));
        let seen = Arc::clone(&probe);
        let wanted = name.clone();
        logging.set_default_log_level(level)?;
        let registration = logging.register(level, move |record| {
            if record.session().as_deref() != Some(wanted.as_str()) {
                return;
            }
            let Ok(mut probe) = seen.try_lock() else {
                return;
            };
            let Some(session) = probe.session.take() else {
                return;
            };
            probe.fired_for = record.session().map(|s| s.into_owned());
            if explicit {
                probe.close_result = Some(session.close().map_err(SzError::from));
            } else {
                drop(session);
            }
        })?;
        let added = add_probe(engine.as_ref());
        drop(registration);
        logging.set_default_log_level(previous)?;

        let probe = probe
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(
            probe.fired_for.as_deref(),
            Some(name.as_str()),
            "no line named the session"
        );
        if explicit {
            assert!(
                matches!(probe.close_result, Some(Err(SzError::CloseInCall(_)))),
                "{:?}",
                probe.close_result
            );
        }
        assert!(added.is_ok() || is_session_closed(&added), "{added:?}");
        // The deferred close ran as the call exited: the session is closed, its name is free.
        assert!(is_session_closed(&engine.get_stats()));
        ExampleEnvironment::open_session(&env, &name)?.close()?;
    }
    logging.set_default_output(SzLogOutput::Stderr)?;
    ExampleEnvironment::cleanup(env)
}

/// Spec §1 metaphone: snapshot import checks the snapshot's config against the metaphone version
/// this process recorded BEFORE it registers it as the default, so a mismatch leaves the
/// repository's default config unchanged.
#[test]
#[serial]
fn snapshot_import_metaphone_mismatch_leaves_default_unchanged() -> SzResult<()> {
    let env = ExampleEnvironment::initialize("snapshot-metaphone")?;
    let source = ExampleEnvironment::open_session(&env, "snapshot-metaphone-src")?;
    add_probe(source.get_engine()?.as_ref())?; // the engine loads (and claims) the template's version
    let path =
        std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(common::scalar("snapshot_file")?);
    export_datastore_snapshot(&source, &path)?;
    source.close()?;
    rewrite_snapshot_metaphone(
        &path,
        common::session_data()?["mismatched_metaphone_version"].clone(),
    )?;

    let target = ExampleEnvironment::open_session(&env, "snapshot-metaphone-dst")?;
    let config_manager = target.get_config_manager()?;
    let default_before = config_manager.get_default_config_id()?;
    let registry_before = config_manager.get_config_registry()?;

    let imported = import_datastore_snapshot(&target, &path);
    assert!(
        matches!(&imported, Err(e) if e.error_code() == Some(9816)),
        "{imported:?}"
    );
    assert_eq!(config_manager.get_default_config_id()?, default_before);
    assert_eq!(config_manager.get_config_registry()?, registry_before);
    assert_eq!(target.get_active_config_id()?, default_before);
    std::fs::remove_file(&path).map_err(|e| SzError::bad_input(e.to_string()))?;
    target.close()?;
    ExampleEnvironment::cleanup(env)
}

/// Sets `G2_CONFIG.SETTINGS.METAPHONE_VERSION` of the snapshot's config line (line 2).
fn rewrite_snapshot_metaphone(path: &std::path::Path, version: Value) -> SzResult<()> {
    let io = |e: std::io::Error| SzError::bad_input(format!("{}: {e}", path.display()));
    let file = std::fs::File::open(path).map_err(io)?;
    let mut lines: Vec<String> = BufReader::new(file)
        .lines()
        .collect::<Result<_, _>>()
        .map_err(io)?;
    let mut config_line: Value = serde_json::from_str(&lines[1])?;
    let mut config: Value =
        serde_json::from_str(config_line["config"].as_str().unwrap_or_default())?;
    config["G2_CONFIG"]["SETTINGS"]["METAPHONE_VERSION"] = version;
    config_line["config"] = Value::String(config.to_string());
    lines[1] = config_line.to_string();
    let mut out = std::fs::File::create(path).map_err(io)?;
    for line in lines {
        writeln!(out, "{line}").map_err(io)?;
    }
    Ok(())
}

/// A plain `SzEnvironmentCore::new` value does not own the native environment, so it cannot open
/// sessions: its `destroy` could never close them (spec §5: one environment per process, and
/// destroy closes everything).
#[test]
#[serial]
fn non_owning_environment_refuses_to_open_sessions() -> SzResult<()> {
    let env = ExampleEnvironment::initialize("non-owning-env")?;
    let runtime = env.get_ini_params().to_string();
    let plain = SzEnvironmentCore::new("non-owning-env", &runtime, false)?;
    let refused = plain
        .session_builder()
        .name("non-owning-env")
        .settings(&test_repo_settings("non-owning-env"))
        .open();
    assert!(
        matches!(&refused, Err(SzError::Configuration(_))),
        "a non-owning environment opened a session: {refused:?}"
    );
    assert!(plain.get_logging().is_ok(), "logging still works on it");
    ExampleEnvironment::cleanup(env)
}

/// Spec §5: the v5 error codes map to their own `SzError` variants.
#[test]
fn session_error_codes_map_to_session_variants() {
    let component = SzComponent::Session;
    type IsVariant = fn(&SzError) -> bool;
    let cases: [(i64, IsVariant); 4] = [
        (9818, |e| matches!(e, SzError::SessionClosed(_))),
        (9819, |e| matches!(e, SzError::SessionCapReached(_))),
        (9820, |e| matches!(e, SzError::CloseInCall(_))),
        (9824, |e| matches!(e, SzError::SessionFaulted(_))),
    ];
    for (code, is_variant) in cases {
        let error = SzError::from_code_with_message(code, component);
        assert!(is_variant(&error), "SENZ{code} mapped to {error:?}");
        assert_eq!(error.error_code(), Some(code));
    }
    // SZ_ERR_ENVIRONMENT_DESTROY_INCOMPLETE ("call destroy again") and SZ_ERR_CLOSE_TIMED_OUT (a later close
    // completes once the in-flight call returns) are retryable: libSz files them under SzDestroyIncompleteError and
    // SzCloseTimedOutError, children of SzRetryableError, which have no variant of their own here.
    for (code, component) in [(9832, SzComponent::Environment), (9833, component)] {
        let error = SzError::from_code_with_message(code, component);
        assert!(
            matches!(error, SzError::Retryable(_)) && error.is_retryable(),
            "SENZ{code} mapped to {error:?}"
        );
    }
}

//! v5 sessions: one environment per process, one `SzSession` per repository.
//!
//! Every test uses the real libSz (no mocks); repositories are `internal://` (in-memory) stores,
//! one per name. Test data: `tests/data/sessions.json`.

mod common;

use serial_test::serial;
use std::collections::BTreeMap;
use sz_rust_sdk::helpers::{ExampleEnvironment, test_repo_settings};
use sz_rust_sdk::prelude::*;

/// Spec §5: dropping a session closes it NOW, even while an engine from it is still held. The
/// engine holds only the session handle, so it cannot keep the session alive: its next call fails
/// with `SessionClosed`.
#[test]
#[serial]
fn engine_errors_after_session_drop() -> SzResult<()> {
    let env = ExampleEnvironment::initialize("session-drop")?;
    let s = env
        .session_builder()
        .name("a")
        .settings(&test_repo_settings("a"))
        .open()?;
    let engine = s.get_engine()?;
    drop(s);
    let result = engine.add_record("TEST", "1", r#"{"NAME_FULL":"X"}"#, None);
    assert!(
        matches!(result, Err(SzError::SessionClosed(_))),
        "{result:?}"
    );
    Ok(())
}

/// Each session is its own repository with its own config: the same records loaded into two
/// sessions resolve exactly as they do in a baseline repository loaded alone (byte for byte), and
/// a data source that only B's config has is refused by A.
#[test]
#[serial]
fn two_sessions_isolated() -> SzResult<()> {
    let env = ExampleEnvironment::initialize("two-sessions")?;
    let records = common::records()?;
    let data_source = common::scalar("data_source")?;
    let extra = common::scalar("extra_data_source")?;

    let mut baseline = BTreeMap::new();
    {
        let session = ExampleEnvironment::open_session_with_data_sources(
            &env,
            "two-sessions-baseline",
            &[data_source.as_str()],
        )?;
        let engine = session.get_engine()?;
        for record in &records {
            engine.add_record(&record.data_source, &record.record_id, &record.json, None)?;
        }
        for record in &records {
            let entity = engine.get_entity(
                EntityRef::Record {
                    data_source: &record.data_source,
                    record_id: &record.record_id,
                },
                None,
            )?;
            baseline.insert(record.record_id.clone(), entity);
        }
        session.close()?;
    }

    let a = ExampleEnvironment::open_session_with_data_sources(
        &env,
        "two-sessions-a",
        &[data_source.as_str()],
    )?;
    let b = ExampleEnvironment::open_session_with_data_sources(
        &env,
        "two-sessions-b",
        &[data_source.as_str(), extra.as_str()],
    )?;
    let (engine_a, engine_b) = (a.get_engine()?, b.get_engine()?);
    for record in &records {
        for engine in [&engine_a, &engine_b] {
            engine.add_record(&record.data_source, &record.record_id, &record.json, None)?;
        }
    }
    for record in &records {
        let key = EntityRef::Record {
            data_source: &record.data_source,
            record_id: &record.record_id,
        };
        let expected = &baseline[&record.record_id];
        assert_eq!(
            &engine_a.get_entity(key.clone(), None)?,
            expected,
            "A {}",
            record.record_id
        );
        assert_eq!(
            &engine_b.get_entity(key, None)?,
            expected,
            "B {}",
            record.record_id
        );
    }

    assert_ne!(
        a.get_active_config_id()?,
        b.get_active_config_id()?,
        "each session runs its own repository's config"
    );

    let watch = common::record("extra_record")?;
    engine_b.add_record(&watch.data_source, &watch.record_id, &watch.json, None)?;
    let loaded = engine_b.get_record(&watch.data_source, &watch.record_id, None)?;
    assert!(
        loaded.contains(&format!(r#""DATA_SOURCE":"{}""#, watch.data_source)),
        "B's record carries B's extra data source: {loaded}"
    );
    let refused = engine_a.add_record(&watch.data_source, &watch.record_id, &watch.json, None);
    assert!(
        matches!(refused, Err(SzError::UnknownDataSource(_))),
        "A loaded a record of a data source only B's config has: {refused:?}"
    );

    // A record of a data source both configs have, loaded into B only, is not in A.
    let only_b = common::record("b_only_record")?;
    engine_b.add_record(&only_b.data_source, &only_b.record_id, &only_b.json, None)?;
    engine_b.get_record(&only_b.data_source, &only_b.record_id, None)?;
    let missing = engine_a.get_record(&only_b.data_source, &only_b.record_id, None);
    assert!(
        matches!(missing, Err(SzError::NotFound(_))),
        "A found a record loaded only into B: {missing:?}"
    );

    a.close()?;
    b.close()?;
    ExampleEnvironment::cleanup(env)
}

/// A session opens on an empty repository (no config): its config manager works at once, and its
/// engine reports no active config until a config is registered and the session reinitializes.
#[test]
#[serial]
fn session_bootstraps_empty_repository() -> SzResult<()> {
    let env = ExampleEnvironment::initialize("session-bootstrap")?;
    let session = env
        .session_builder()
        .name("session-bootstrap")
        .settings(&test_repo_settings("session-bootstrap"))
        .open()?;
    assert_eq!(session.name(), "session-bootstrap");
    let config_manager = session.get_config_manager()?;
    assert_eq!(config_manager.get_default_config_id()?, 0);
    let no_config = session.get_active_config_id();
    assert!(
        matches!(&no_config, Err(e) if e.error_code() == Some(9836)),
        "{no_config:?}"
    );

    let config = env.create_config()?;
    let config_id = config_manager.register_config(&config.export()?, Some("bootstrap"))?;
    config_manager.set_default_config_id(config_id)?;
    session.reinitialize(config_id)?;
    assert_eq!(session.get_active_config_id()?, config_id);
    let probe = common::session_data()?;
    session.get_engine()?.add_record(
        probe["probe_data_source"].as_str().unwrap_or_default(),
        probe["probe_record_id"].as_str().unwrap_or_default(),
        &probe["probe_record"].to_string(),
        None,
    )?;
    session.close()?;
    ExampleEnvironment::cleanup(env)
}

/// A session opened with an explicit config ID runs that config, not the repository default.
#[test]
#[serial]
fn session_builder_config_id() -> SzResult<()> {
    let env = ExampleEnvironment::initialize("session-config-id")?;
    let first = ExampleEnvironment::open_session(&env, "session-config-id")?;
    let config_manager = first.get_config_manager()?;
    let default_id = config_manager.get_default_config_id()?;
    let config = env.create_config()?;
    config.register_data_source(&common::scalar("extra_data_source")?)?;
    let other_id = config_manager.register_config(&config.export()?, Some("other"))?;
    first.close()?;

    let session = env
        .session_builder()
        .name("session-config-id")
        .settings(&test_repo_settings("session-config-id"))
        .config_id(other_id)
        .open()?;
    assert_ne!(other_id, default_id);
    assert_eq!(session.get_active_config_id()?, other_id);
    session.close()?;
    ExampleEnvironment::cleanup(env)
}

/// Sessions never cross-check repositories: two sessions on one repository both open, like two
/// processes on one database, and a record one adds the other reads.
#[test]
#[serial]
fn same_repository_twice_both_open() -> SzResult<()> {
    let env = ExampleEnvironment::initialize("session-twice")?;
    let settings = test_repo_settings("session-twice");
    let probe = common::session_data()?;
    let (data_source, record_id) = (
        probe["probe_data_source"].as_str().unwrap_or_default(),
        probe["probe_record_id"].as_str().unwrap_or_default(),
    );
    let first = open_with_config(&env, "twice-1", &settings)?;
    let second = open_with_config(&env, "twice-2", &settings)?;
    first.get_engine()?.add_record(
        data_source,
        record_id,
        &probe["probe_record"].to_string(),
        None,
    )?;
    let read = second
        .get_engine()?
        .get_record(data_source, record_id, None)?;
    assert!(read.contains(record_id), "{read}");
    second.close()?;
    first.close()?;
    ExampleEnvironment::cleanup(env)
}

/// Two repositories given the same `STORE.TENANT_UUID` carry one identity and both open: each
/// session checks only its own repository, and each keeps only its own data. Always two separate
/// in-memory databases, whatever `SENZING_ENGINE_CONFIGURATION_JSON` names.
#[test]
#[serial]
fn same_tenant_uuid_on_two_repositories_both_open() -> SzResult<()> {
    let env = ExampleEnvironment::initialize("session-tenant-twice")?;
    let tenant = common::scalar("tenant_uuid")?;
    let probe = common::session_data()?;
    let (data_source, record_id) = (
        probe["probe_data_source"].as_str().unwrap_or_default(),
        probe["probe_record_id"].as_str().unwrap_or_default(),
    );
    let settings_of = |repository: &str| {
        serde_json::json!({
            "SQL": { "CONNECTION": format!("internal://na:na@/{repository}") },
            "STORE": { "TENANT_UUID": tenant },
        })
        .to_string()
    };
    let one = open_with_config(&env, "tenant-one", &settings_of("tenant-twice-one"))?;
    let two = open_with_config(&env, "tenant-two", &settings_of("tenant-twice-two"))?;
    for session in [&one, &two] {
        let info: serde_json::Value =
            serde_json::from_str(&session.get_diagnostic()?.get_repository_info()?)?;
        assert_eq!(info["tenantUuid"].as_str(), Some(tenant.as_str()), "{info}");
    }
    one.get_engine()?.add_record(
        data_source,
        record_id,
        &probe["probe_record"].to_string(),
        None,
    )?;
    assert!(
        one.get_engine()?
            .get_record(data_source, record_id, None)
            .is_ok()
    );
    let other = two.get_engine()?.get_record(data_source, record_id, None);
    assert!(
        matches!(other, Err(SzError::NotFound(_))),
        "repository two returned one's record: {other:?}"
    );
    two.close()?;
    one.close()?;
    ExampleEnvironment::cleanup(env)
}

/// Spec §5 "Builder reaches the environment": a session needs a name and settings.
#[test]
#[serial]
fn session_builder_requires_name_and_settings() -> SzResult<()> {
    let env = ExampleEnvironment::initialize("session-builder-args")?;
    let no_name = env
        .session_builder()
        .settings(&test_repo_settings("x"))
        .open();
    assert!(matches!(no_name, Err(SzError::BadInput(_))));
    let no_settings = env.session_builder().name("x").open();
    assert!(matches!(no_settings, Err(SzError::BadInput(_))));
    ExampleEnvironment::cleanup(env)
}

/// The diagnostic purges only the repository it names (`repositoryId` from
/// `get_repository_info`); another ID is refused before anything is deleted (SENZ9825).
#[test]
#[serial]
fn purge_repository_takes_expected_repository_id() -> SzResult<()> {
    let env = ExampleEnvironment::initialize("session-purge")?;
    let session = ExampleEnvironment::open_session(&env, "session-purge")?;
    let probe = common::session_data()?;
    let (data_source, record_id) = (
        probe["probe_data_source"].as_str().unwrap_or_default(),
        probe["probe_record_id"].as_str().unwrap_or_default(),
    );
    let engine = session.get_engine()?;
    engine.add_record(
        data_source,
        record_id,
        &probe["probe_record"].to_string(),
        None,
    )?;

    let diagnostic = session.get_diagnostic()?;
    let info: serde_json::Value = serde_json::from_str(&diagnostic.get_repository_info()?)?;
    let repository_id = info["repositoryId"]
        .as_str()
        .ok_or_else(|| SzError::bad_input(format!("no repositoryId in {info}")))?
        .to_string();

    let wrong = diagnostic.purge_repository("not-this-repository");
    assert!(
        matches!(&wrong, Err(e) if e.error_code() == Some(9825)),
        "{wrong:?}"
    );
    assert!(engine.get_record(data_source, record_id, None).is_ok());

    diagnostic.purge_repository(&repository_id)?;
    let gone = engine.get_record(data_source, record_id, None);
    assert!(matches!(gone, Err(SzError::NotFound(_))), "{gone:?}");
    session.close()?;
    ExampleEnvironment::cleanup(env)
}

/// Opens `name` on `settings`, registering a default configuration when the repository has none
/// (as `ExampleEnvironment::open_session` does for its own settings).
fn open_with_config(
    env: &SzEnvironmentCore,
    name: &str,
    settings: &str,
) -> SzResult<SzSessionCore> {
    let session = env.session_builder().name(name).settings(settings).open()?;
    let config_mgr = session.get_config_manager()?;
    if config_mgr.get_default_config_id()? == 0 {
        let config = env.create_config()?;
        let config_id =
            config_mgr.register_config(&config.export()?, Some("Default configuration"))?;
        config_mgr.set_default_config_id(config_id)?;
        session.reinitialize(config_id)?;
    }
    Ok(session)
}

/// `STORE.TENANT_UUID` in the session settings passes through to libSz: a new repository takes the
/// UUID as its identity (`tenantUuid` in `get_repository_info`, lowercase, beside `repositoryId`);
/// reopening it with the same UUID passes, and with another is refused (SENZ9825, `Configuration`);
/// a malformed UUID is refused (SENZ9837, `BadInput`).
#[test]
#[serial]
fn tenant_uuid_provisions_and_checks_the_repository() -> SzResult<()> {
    let env = ExampleEnvironment::initialize("session-tenant-uuid")?;
    let data = common::session_data()?;
    let field = |key: &str| {
        data[key]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| SzError::bad_input(format!("sessions.json has no {key}")))
    };
    let (tenant, other) = (field("tenant_uuid")?, field("other_tenant_uuid")?);
    let mut settings: serde_json::Value = serde_json::from_str(&test_repo_settings("tenant-uuid"))?;
    let mut settings_for = |uuid: &str| {
        settings["STORE"] = serde_json::json!({ "TENANT_UUID": uuid });
        settings.to_string()
    };

    let session = open_with_config(&env, "tenant-uuid", &settings_for(&tenant.to_uppercase()))?;
    let info: serde_json::Value =
        serde_json::from_str(&session.get_diagnostic()?.get_repository_info()?)?;
    assert_eq!(info["tenantUuid"].as_str(), Some(tenant.as_str()), "{info}");
    assert!(info["repositoryId"].is_string(), "{info}");
    session.close()?;

    let same = open_with_config(&env, "tenant-uuid", &settings_for(&tenant))?;
    let again: serde_json::Value =
        serde_json::from_str(&same.get_diagnostic()?.get_repository_info()?)?;
    assert_eq!(again["repositoryId"], info["repositoryId"], "{again}");
    same.close()?;

    let refused = env
        .session_builder()
        .name("tenant-uuid-other")
        .settings(&settings_for(&other))
        .open();
    match &refused {
        Err(e) => {
            assert_eq!(e.error_code(), Some(9825), "{e:?}");
            assert!(matches!(e, SzError::Configuration(_)), "{e:?}");
            let message = e.to_string();
            assert!(message.contains("STORE.TENANT_UUID"), "{message}");
            assert!(
                message.contains(&tenant) && message.contains(&other),
                "{message}"
            );
        }
        Ok(_) => panic!("a repository holding another tenant's ID opened"),
    }

    let malformed = field("malformed_tenant_uuid")?;
    let bad = env
        .session_builder()
        .name("tenant-uuid-malformed")
        .settings(&settings_for(&malformed))
        .open();
    match &bad {
        Err(e) => {
            assert_eq!(e.error_code(), Some(9837), "{e:?}");
            assert!(matches!(e, SzError::BadInput(_)), "{e:?}");
            assert!(e.to_string().contains("STORE.TENANT_UUID"), "{e}");
        }
        Ok(_) => panic!("a malformed TENANT_UUID opened"),
    }
    ExampleEnvironment::cleanup(env)
}

/// `SzSessionCore` is an owned value the application may share across threads.
#[test]
fn session_core_is_send_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<SzSessionCore>();
    assert_send_sync::<Box<dyn SzSession>>();
    assert_send_sync::<Box<dyn SzConfig>>();
    assert_send_sync::<Box<dyn SzConfigManager>>();
}

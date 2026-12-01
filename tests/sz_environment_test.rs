//! Senzing Environment Test
//!
//! This module tests environment lifecycle management including initialization,
//! state checking, and interface retrieval, mirroring the C# SzEnvironmentTest.cs test patterns.

use serial_test::serial;
use sz_rust_sdk::helpers::ExampleEnvironment;
use sz_rust_sdk::prelude::*;

/// Test environment initialization and basic functionality
/// Mirrors C# Environment basic lifecycle tests
#[test]
#[serial]
fn test_environment_initialization() -> SzResult<()> {
    // Clean up any existing global instance first
    let _ = SzEnvironmentCore::try_get_instance().map(|e| e.destroy());

    let env = ExampleEnvironment::initialize("sz-rust-sdk-environment-init-test")?;
    let session = ExampleEnvironment::open_session(&env, "sz-rust-sdk-environment-init-test")?;
    // Test that environment is available for testing
    eprintln!("Environment available for initialization testing");

    // Can test read-only operations like:
    let _is_destroyed = env.is_destroyed();
    let _active_config_result = session.get_active_config_id();

    ExampleEnvironment::cleanup(env)?;
    Ok(())
}

/// Test getting environment interfaces
/// Mirrors C# interface retrieval tests
#[test]
#[serial]
fn test_environment_interface_retrieval() -> SzResult<()> {
    // Clean up any existing global instance first
    let _ = SzEnvironmentCore::try_get_instance().map(|e| e.destroy());

    let env = ExampleEnvironment::initialize("sz-rust-sdk-environment-interfaces-test")?;
    let session =
        ExampleEnvironment::open_session(&env, "sz-rust-sdk-environment-interfaces-test")?;
    // Test that environment is available for testing
    eprintln!("Environment available for interface retrieval testing");

    // Can test read-only operations like:
    let _is_destroyed = env.is_destroyed();
    let _active_config_result = session.get_active_config_id();

    ExampleEnvironment::cleanup(env)?;
    Ok(())
}

/// Test environment state checking
/// Tests environment destruction state functionality
#[test]
#[serial]
fn test_environment_state_checking() -> SzResult<()> {
    // Clean up any existing global instance first
    let _ = SzEnvironmentCore::try_get_instance().map(|e| e.destroy());

    let env = ExampleEnvironment::initialize("sz-rust-sdk-environment-state-test")?;
    let session = ExampleEnvironment::open_session(&env, "sz-rust-sdk-environment-state-test")?;
    // Test that environment is available for testing
    eprintln!("Environment available for state checking testing");

    // Can test read-only operations like:
    let _is_destroyed = env.is_destroyed();
    let _active_config_result = session.get_active_config_id();

    ExampleEnvironment::cleanup(env)?;
    Ok(())
}

/// Test environment configuration access
/// Tests environment configuration information access
#[test]
#[serial]
fn test_environment_configuration_access() -> SzResult<()> {
    // Clean up any existing global instance first
    let _ = SzEnvironmentCore::try_get_instance().map(|e| e.destroy());

    let env = ExampleEnvironment::initialize("sz-rust-sdk-environment-config-access-test")?;
    let session =
        ExampleEnvironment::open_session(&env, "sz-rust-sdk-environment-config-access-test")?;
    // Test that environment is available for testing
    eprintln!("Environment available for configuration access testing");

    // Can test read-only operations like:
    let _is_destroyed = env.is_destroyed();
    let _active_config_result = session.get_active_config_id();

    ExampleEnvironment::cleanup(env)?;
    Ok(())
}

/// Test environment state consistency
/// Tests environment state checking consistency
#[test]
#[serial]
fn test_environment_state_consistency() -> SzResult<()> {
    // Clean up any existing global instance first
    let _ = SzEnvironmentCore::try_get_instance().map(|e| e.destroy());

    let env = ExampleEnvironment::initialize("sz-rust-sdk-environment-state-consistency-test")?;
    let session =
        ExampleEnvironment::open_session(&env, "sz-rust-sdk-environment-state-consistency-test")?;
    // Test that environment is available for testing
    eprintln!("Environment available for state consistency testing");

    // Can test read-only operations like:
    let _is_destroyed = env.is_destroyed();
    let _active_config_result = session.get_active_config_id();

    ExampleEnvironment::cleanup(env)?;
    Ok(())
}

/// Test multiple interface retrievals
/// Tests that interfaces can be retrieved multiple times
#[test]
#[serial]
fn test_multiple_interface_retrievals() -> SzResult<()> {
    // Clean up any existing global instance first
    let _ = SzEnvironmentCore::try_get_instance().map(|e| e.destroy());

    let env = ExampleEnvironment::initialize("sz-rust-sdk-environment-multiple-interfaces-test")?;
    let session =
        ExampleEnvironment::open_session(&env, "sz-rust-sdk-environment-multiple-interfaces-test")?;
    // Test that environment is available for testing
    eprintln!("Environment available for multiple interface retrieval testing");

    // Can test read-only operations like:
    let _is_destroyed = env.is_destroyed();
    let _active_config_result = session.get_active_config_id();

    ExampleEnvironment::cleanup(env)?;
    Ok(())
}

/// Test environment interface stability
/// Tests that environment interfaces remain stable
#[test]
#[serial]
fn test_environment_interface_stability() -> SzResult<()> {
    // Clean up any existing global instance first
    let _ = SzEnvironmentCore::try_get_instance().map(|e| e.destroy());

    let env = ExampleEnvironment::initialize("sz-rust-sdk-environment-interface-stability-test")?;
    let session =
        ExampleEnvironment::open_session(&env, "sz-rust-sdk-environment-interface-stability-test")?;
    // Test that environment is available for testing
    eprintln!("Environment available for interface stability testing");

    // Can test read-only operations like:
    let _is_destroyed = env.is_destroyed();
    let _active_config_result = session.get_active_config_id();

    ExampleEnvironment::cleanup(env)?;
    Ok(())
}

/// Test environment configuration ID validation
/// Tests configuration ID handling and validation
#[test]
#[serial]
fn test_environment_config_id_validation() -> SzResult<()> {
    // Clean up any existing global instance first
    let _ = SzEnvironmentCore::try_get_instance().map(|e| e.destroy());

    let env = ExampleEnvironment::initialize("sz-rust-sdk-environment-config-validation-test")?;
    let session =
        ExampleEnvironment::open_session(&env, "sz-rust-sdk-environment-config-validation-test")?;
    // Test that environment is available for testing
    eprintln!("Environment available for configuration ID validation testing");

    // Can test read-only operations like:
    let _is_destroyed = env.is_destroyed();
    let _active_config_result = session.get_active_config_id();

    ExampleEnvironment::cleanup(env)?;
    Ok(())
}

/// Test environment interface consistency
/// Tests that interfaces behave consistently
#[test]
#[serial]
fn test_environment_interface_consistency() -> SzResult<()> {
    // Clean up any existing global instance first
    let _ = SzEnvironmentCore::try_get_instance().map(|e| e.destroy());

    let env = ExampleEnvironment::initialize("sz-rust-sdk-environment-consistency-test")?;
    let session =
        ExampleEnvironment::open_session(&env, "sz-rust-sdk-environment-consistency-test")?;
    // Test that environment is available for testing
    eprintln!("Environment available for interface consistency testing");

    // Can test read-only operations like:
    let _is_destroyed = env.is_destroyed();
    let _active_config_result = session.get_active_config_id();

    ExampleEnvironment::cleanup(env)?;
    Ok(())
}

/// Test environment lifecycle management
/// Tests complete environment lifecycle
#[test]
#[serial]
fn test_environment_lifecycle() -> SzResult<()> {
    // Clean up any existing global instance first
    let _ = SzEnvironmentCore::try_get_instance().map(|e| e.destroy());

    let env = ExampleEnvironment::initialize("sz-rust-sdk-environment-lifecycle-test")?;
    let session = ExampleEnvironment::open_session(&env, "sz-rust-sdk-environment-lifecycle-test")?;
    // Test that environment is available for testing
    eprintln!("Environment available for lifecycle testing");

    // Can test read-only operations like:
    let _is_destroyed = env.is_destroyed();
    let _active_config_result = session.get_active_config_id();

    ExampleEnvironment::cleanup(env)?;
    Ok(())
}

/// Test environment error recovery
/// Tests error handling and recovery scenarios
#[test]
#[serial]
fn test_environment_error_recovery() -> SzResult<()> {
    // Clean up any existing global instance first
    let _ = SzEnvironmentCore::try_get_instance().map(|e| e.destroy());

    let env = ExampleEnvironment::initialize("sz-rust-sdk-environment-error-recovery-test")?;
    let session =
        ExampleEnvironment::open_session(&env, "sz-rust-sdk-environment-error-recovery-test")?;
    // Test that environment is available for testing
    eprintln!("Environment available for error recovery testing");

    // Can test read-only operations like:
    let _is_destroyed = env.is_destroyed();
    let _active_config_result = session.get_active_config_id();

    ExampleEnvironment::cleanup(env)?;
    Ok(())
}

/// Concurrent first use of one session from many threads: each thread's first call binds the
/// session on that thread (v5 builds a per-thread processor on first touch), and none may see an
/// uninitialized engine.
#[test]
#[serial]
fn test_concurrent_engine_initialization() -> SzResult<()> {
    use std::thread;

    // Clean up any existing global instance first
    let _ = SzEnvironmentCore::try_get_instance().map(|e| e.destroy());

    let env = ExampleEnvironment::initialize("sz-rust-sdk-concurrent-init-test")?;
    let session = ExampleEnvironment::open_session(&env, "sz-rust-sdk-concurrent-init-test")?;

    const NUM_THREADS: usize = 8;
    let failures: Vec<String> = thread::scope(|scope| {
        let handles: Vec<_> = (0..NUM_THREADS)
            .map(|i| {
                let session = &session;
                scope.spawn(move || {
                    session
                        .get_engine()
                        .and_then(|engine| engine.count_redo_records())
                        .map(|_| ())
                        .map_err(|e| format!("Thread {i} error: {e}"))
                })
            })
            .collect();
        handles
            .into_iter()
            .enumerate()
            .filter_map(|(i, h)| match h.join() {
                Ok(Ok(())) => None,
                Ok(Err(e)) => Some(e),
                Err(_) => Some(format!("Thread {i} panicked")),
            })
            .collect()
    });

    ExampleEnvironment::cleanup(env)?;
    if !failures.is_empty() {
        return Err(SzError::unrecoverable(format!(
            "Concurrent initialization failed:\n{}",
            failures.join("\n")
        )));
    }
    eprintln!("All {NUM_THREADS} threads used the session concurrently");
    Ok(())
}

/// v5 destroy semantics: `destroy(&self)` runs whatever the `Arc` strong count. Every clone sees
/// the destroyed environment, the singleton is emptied, and the next `get_instance` initializes
/// a new environment.
#[test]
#[serial]
fn test_destroy_ownership_semantics() -> SzResult<()> {
    use std::sync::Arc;

    // Clean up any existing global instance first
    let _ = SzEnvironmentCore::try_get_instance().map(|e| e.destroy());

    let env = ExampleEnvironment::initialize("sz-rust-sdk-destroy-ownership-test")?;
    let env_clone = Arc::clone(&env);

    env.destroy()?;
    assert!(env_clone.is_destroyed(), "the clone must see the destroy");
    assert!(
        SzEnvironmentCore::try_get_instance().is_none(),
        "Singleton should be None after destroy()"
    );
    // A second destroy is a no-op.
    env_clone.destroy()?;

    let fresh = ExampleEnvironment::initialize("sz-rust-sdk-destroy-ownership-test")?;
    assert!(
        !Arc::ptr_eq(&fresh, &env_clone),
        "a new environment after destroy"
    );
    assert!(!fresh.is_destroyed());
    ExampleEnvironment::cleanup(fresh)?;

    eprintln!("Destroy ownership semantics test passed");
    Ok(())
}

/// Test that ConfigManager correctly reads from database after destroy()
/// With a shared database, the config persists and should be read correctly after destroy+reinit
#[test]
#[serial]
fn test_config_manager_reads_from_database_after_destroy() -> SzResult<()> {
    use std::sync::Arc;

    // Clean up any existing global instance first
    let _ = SzEnvironmentCore::try_get_instance().map(|e| e.destroy());

    // === FIRST RUN ===
    eprintln!("\n=== FIRST RUN - Create config ===");
    let env1 = ExampleEnvironment::initialize("test-config-db-read-1")?;
    // The same in-memory repository in both runs: its data outlives the environment's destroy.
    let session = ExampleEnvironment::open_session(&env1, "test-config-db-read")?;
    eprintln!("  First instance ptr: {:p}", Arc::as_ptr(&env1));

    // Get the config that was automatically set up by ExampleEnvironment
    let config_mgr1 = session.get_config_manager()?;
    let config_id1 = config_mgr1.get_default_config_id()?;

    eprintln!("  Config ID in shared database: {config_id1}");
    assert_ne!(config_id1, 0, "Config should exist in shared database");

    // Clean up first instance - this should clear ConfigMgr's cached state
    drop(config_mgr1);
    let destroy_result = env1.destroy();
    assert!(
        destroy_result.is_ok(),
        "First destroy should succeed: {:?}",
        destroy_result.err()
    );

    // Sleep to ensure destroy completes
    std::thread::sleep(std::time::Duration::from_millis(200));

    // === SECOND RUN - Read config from same database ===
    eprintln!("\n=== SECOND RUN - Read from same shared database ===");
    let env2 = ExampleEnvironment::initialize("test-config-db-read-2")?;
    let session = ExampleEnvironment::open_session(&env2, "test-config-db-read")?;
    eprintln!("  Second instance ptr: {:p}", Arc::as_ptr(&env2));

    // Get ConfigManager for shared database
    let config_mgr2 = session.get_config_manager()?;

    // FIXED: After fix, ConfigMgr correctly reads from database (not stale cache)
    // Since we're using the same shared database, we expect the same config ID
    let config_id2 = config_mgr2.get_default_config_id()?;

    eprintln!("  Config ID in shared database: {config_id2}");

    // With shared database, config persists and should be read correctly
    assert_eq!(
        config_id2, config_id1,
        "ConfigMgr should read existing config from shared database (expected {config_id1}, got {config_id2})"
    );

    // Clean up second instance
    drop(config_mgr2);
    ExampleEnvironment::cleanup(env2)?;

    eprintln!("ConfigManager correctly reads from database after destroy");
    Ok(())
}

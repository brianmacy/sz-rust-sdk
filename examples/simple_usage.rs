//! Simple example demonstrating the v5 SDK usage pattern:
//! 1. Create SzEnvironmentCore: one per process, with the RUNTIME settings
//! 2. Open an SzSessionCore: one per repository, with that repository's SESSION settings
//! 3. Access components through traits, set up configuration and add a record

use sz_rust_sdk::prelude::*;

fn main() -> SzResult<()> {
    // Runtime settings JSON - adjust paths for your platform
    let runtime_settings = r#"{
        "PIPELINE": {
            "CONFIGPATH": "/opt/homebrew/opt/senzing/er/resources/templates",
            "RESOURCEPATH": "/opt/homebrew/opt/senzing/er/resources",
            "SUPPORTPATH": "/opt/homebrew/opt/senzing/data"
        }
    }"#;
    // Session settings: the repository (here an in-memory one named "customers")
    let session_settings = r#"{"SQL": {"CONNECTION": "internal://na:na@/customers"}}"#;

    // Step 1: Create the environment (one per process)
    let env = SzEnvironmentCore::get_instance("simple-example", runtime_settings, false)?;

    // Step 2: Open a session on the repository; an empty repository opens too
    let session = env
        .session_builder()
        .name("customers")
        .settings(session_settings)
        .open()?;

    // Step 3: Set up configuration through traits (Box<dyn SzConfigManager>, Box<dyn SzConfig>)
    let config_mgr = session.get_config_manager()?;
    let config = env.create_config()?;

    // Register a data source
    config.register_data_source("CUSTOMERS")?;

    // Export and register the configuration
    let config_json = config.export()?;
    let config_id = config_mgr.set_default_config(&config_json, Some("Added CUSTOMERS"))?;
    println!("Configuration registered with ID: {config_id}");
    // The session opened before the repository had a config: activate the new default
    session.reinitialize(config_id)?;

    // Get engine through traits (Box<dyn SzEngine>)
    let engine = session.get_engine()?;

    // Step 4: Add a record
    let record = r#"{"NAME_FULL": "John Smith", "EMAIL_ADDRESS": "john@example.com"}"#;
    // With default flags (no WITH_INFO), add_record returns SZ_NO_INFO (empty);
    // pass Some(SzFlags::WITH_INFO) if you want the resolution info document.
    let info = engine.add_record("CUSTOMERS", "CUST001", record, None)?;
    if info.is_empty() {
        println!("Record CUST001 added.");
    } else {
        println!("Record CUST001 added: {info}");
    }

    // Step 5: Search for the entity
    let search_attrs = r#"{"NAME_FULL": "Jon Smith"}"#;
    let results = engine.search_by_attributes(search_attrs, None, None)?;
    println!("Search results: {results}");

    // Cleanup
    env.destroy()?;

    Ok(())
}

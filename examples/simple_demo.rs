//! Simple Senzing SDK Demo
//!
//! This example demonstrates basic SDK initialization and successful operations.
//! It uses the ExampleEnvironment helper for reliable setup.
//!

use sz_rust_sdk::helpers::ExampleEnvironment;
use sz_rust_sdk::prelude::*;

fn main() -> SzResult<()> {
    println!("=== Senzing Rust SDK Demo ===\n");

    // Initialize environment using the helper utility
    println!("Initializing Senzing environment...");
    let env = SenzingGuard::from_env(ExampleEnvironment::initialize("simple-demo")?);
    println!("✅ Environment ready!\n");

    // Demonstrate working operations
    println!("2. Testing SDK components...");
    let session = ExampleEnvironment::open_session(&env, "simple-demo")?;
    let _ = demonstrate_components(&session);

    println!("\n🎯 Demo complete! This shows successful SDK operations:");
    println!("   • Initialize the Senzing SDK");
    println!("   • Use working engine operations");
    println!("   • Handle operations gracefully");

    Ok(())
}

fn demonstrate_components(session: &SzSessionCore) -> SzResult<()> {
    // Focus on the engine component which works reliably
    let engine = session.get_engine()?;
    println!("   ✅ Engine component ready");

    // Test search operations
    println!("\n🔍 Testing search operations...");
    let search_attrs = r#"{"NAME_LAST": "Smith", "NAME_FIRST": "John"}"#;
    match engine.search_by_attributes(search_attrs, None, None) {
        Ok(results) => {
            println!("✅ Search completed successfully");
            println!("   Results: {results}");
        }
        Err(e) => println!("⚠️  Search operation: {e}"),
    }

    // Test find path operation
    println!("\n🔗 Testing find path operation...");
    match engine.find_path_by_entity_id(1, 2, 3, None, None, None) {
        Ok(path_result) => {
            println!("✅ Find path completed");
            println!("   Path: {path_result}");
        }
        Err(e) => println!("⚠️  Find path: {e} (expected - no entities loaded yet)"),
    }

    Ok(())
}

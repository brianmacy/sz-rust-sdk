//! # Senzing Rust SDK
//!
//! This crate provides a Rust interface to the Senzing entity resolution engine.
//! It follows the same patterns as other Senzing SDKs while leveraging Rust's
//! type safety and zero-cost abstractions.
//!
//! ## Architecture
//!
//! The SDK is organized around the following core traits:
//! - [`SzEnvironment`] - The process tier: one per process; opens sessions
//! - [`SzSession`] - The repository tier: one per repository (engine, config manager, diagnostic)
//! - [`SzEngine`] - Core entity resolution operations
//! - [`SzConfig`] - Configuration management
//! - [`SzConfigManager`] - Configuration lifecycle management
//! - [`SzDiagnostic`] - System diagnostics and monitoring
//! - [`SzProduct`] - Version and license information
//! - [`SzLogging`] - Native logging callbacks, levels and default output (see [`logging`])
//!
//! ## Usage
//!
//! ```rust,no_run
//! use sz_rust_sdk::prelude::*;
//!
//! // The environment: one per process, initialized once with the RUNTIME settings
//! let runtime_settings = r#"{
//!     "PIPELINE": {
//!         "CONFIGPATH": "/etc/opt/senzing",
//!         "RESOURCEPATH": "/opt/senzing/er/resources",
//!         "SUPPORTPATH": "/opt/senzing/data"
//!     }
//! }"#;
//! let env = SzEnvironmentCore::get_instance("my-app", runtime_settings, false)?;
//!
//! // A session: one per repository, opened with that repository's SESSION settings
//! let session = env
//!     .session_builder()
//!     .name("customers")
//!     .settings(r#"{"SQL": {"CONNECTION": "internal://na:na@/customers"}}"#)
//!     .open()?;
//!
//! // Get the engine of that repository
//! let engine = session.get_engine()?;
//!
//! // Add a record for entity resolution
//! let result = engine.add_record(
//!     "CUSTOMERS",
//!     "CUST001",
//!     r#"{"NAME_FULL": "John Smith", "EMAIL": "john@example.com"}"#,
//!     None
//! )?;
//!
//! println!("Entity resolution result: {}", result);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![warn(missing_docs)]

pub mod core;
pub mod error;
mod error_category_bridge; // Internal - hand-written category->SzError adapter (NOT generated)
// Internal - generated SzErrorCategory taxonomy, from sz-rust-sdk-ffi. `as_class_str`/`ALL` are
// unused here (this crate maps categories straight to SzError variants, not class-name strings) --
// they exist for symmetry with senzing-sys's own consumption of the same generator.
#[allow(dead_code)]
mod error_category_generated;
mod ffi; // Internal FFI module - not part of public API
pub mod flags;
pub mod logging;
pub mod traits;
pub mod types;

// Internal helpers module - only for examples and tests, not part of public API
// Hidden from documentation but accessible for internal use
#[doc(hidden)]
pub mod helpers;

// Public API from core module
pub use core::SenzingGuard;
pub use core::{SzEnvironmentCore, SzEnvironmentCoreBuilder};
pub use core::{SzSessionBuilder, SzSessionCore};
pub use core::{export_datastore_snapshot, import_datastore_snapshot};
pub use error::*;
pub use flags::*;
pub use logging::*;
pub use traits::*;
pub use types::*;

/// Prelude module for convenient imports
///
/// Import this to get access to all commonly used types:
/// - [`SzEnvironmentCore`] - The main environment singleton
/// - [`SenzingGuard`] - RAII wrapper for automatic cleanup
/// - All traits ([`SzEngine`], [`SzConfig`], etc.)
/// - Error types and result aliases
/// - Flag types for controlling operations
pub mod prelude {
    pub use crate::core::SenzingGuard;
    pub use crate::core::{SzEnvironmentCore, SzEnvironmentCoreBuilder};
    pub use crate::core::{SzSessionBuilder, SzSessionCore};
    pub use crate::core::{export_datastore_snapshot, import_datastore_snapshot};
    pub use crate::error::*;
    pub use crate::flags::*;
    pub use crate::logging::*;
    pub use crate::traits::*;
    pub use crate::types::*;
}

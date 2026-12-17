//! # Senzing Rust SDK
//!
//! This crate provides a Rust interface to the Senzing entity resolution engine.
//! It follows the same patterns as other Senzing SDKs while leveraging Rust's
//! type safety and zero-cost abstractions.
//!
//! ## Architecture
//!
//! The SDK is organized around the following core traits:
//! - [`SzEnvironment`] - Main entry point and factory for other components
//! - [`SzEngine`] - Core entity resolution operations
//! - [`SzConfig`] - Configuration management
//! - [`SzConfigManager`] - Configuration lifecycle management
//! - [`SzDiagnostic`] - System diagnostics and monitoring
//! - [`SzProduct`] - Version and license information
//!
//! Logging is not a trait: [`SzLogging`] is a static interface over native logging, independent of
//! the environment (see [`logging`]).
//!
//! ## Usage
//!
//! ```rust,no_run
//! use sz_rust_sdk::prelude::*;
//!
//! // Initialize the Senzing environment with proper settings
//! let settings = r#"{
//!     "PIPELINE": {
//!         "CONFIGPATH": "/etc/opt/senzing",
//!         "RESOURCEPATH": "/opt/senzing/er/resources",
//!         "SUPPORTPATH": "/opt/senzing/data"
//!     },
//!     "SQL": {
//!         "CONNECTION": "internal://"
//!     }
//! }"#;
//! let env = SzEnvironmentCore::new("my-app", settings, false)?;
//!
//! // Get the engine instance
//! let engine = env.get_engine()?;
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
    pub use crate::error::*;
    pub use crate::flags::*;
    pub use crate::logging::*;
    pub use crate::traits::*;
    pub use crate::types::*;
}

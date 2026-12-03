//! Handling errors from the Senzing SDK.
//!
//! Every SDK method returns [`SzResult<T>`], which is `Result<T, SzError>`.
//! When an operation fails, the SDK maps the native Senzing error code to the
//! appropriate [`SzError`] variant and includes the original error message.
//!
//! # Deciding what to do with an error
//!
//! The error hierarchy tells you how to respond:
//!
//! * **Retryable** — temporary failure; the same call may succeed if you
//!   retry after a brief delay.
//!   * [`DatabaseConnectionLost`](SzError::DatabaseConnectionLost) — connection dropped
//!   * [`DatabaseTransient`](SzError::DatabaseTransient) — deadlock, lock timeout
//!   * [`RetryTimeoutExceeded`](SzError::RetryTimeoutExceeded) — internal retry budget exhausted
//! * **Bad input** — the caller supplied invalid data; fix the request and try again.
//!   * [`NotFound`](SzError::NotFound) — entity or record does not exist
//!   * [`UnknownDataSource`](SzError::UnknownDataSource) — data source not registered
//! * **Unrecoverable** — the SDK is in a broken state; reinitialize.
//!   * [`Database`](SzError::Database) — permanent database failure
//!   * [`License`](SzError::License) — license expired or invalid
//!   * [`NotInitialized`](SzError::NotInitialized) — SDK not yet initialized
//!   * [`Unhandled`](SzError::Unhandled) — unexpected internal error
//! * **Configuration** — fix the configuration and reinitialize.
//! * **ReplaceConflict** — the default config was changed by another process.
//!
//! # Handling errors from Senzing calls
//!
//! ## Quick classification
//!
//! Use the boolean helpers to branch on error category:
//!
//! ```no_run
//! use sz_rust_sdk::prelude::*;
//! use std::thread;
//! use std::time::Duration;
//!
//! # fn example(engine: &dyn SzEngine) -> SzResult<()> {
//! let record = r#"{"NAME_FULL": "John Smith"}"#;
//! match engine.add_record("CUSTOMERS", "1", record, None) {
//!     Ok(info) => println!("Added: {info}"),
//!     Err(ref e) if e.is_retryable() => {
//!         eprintln!("Temporary failure, retrying: {e}");
//!         thread::sleep(Duration::from_secs(1));
//!     }
//!     Err(ref e) if e.is_bad_input() => {
//!         eprintln!("Bad input, skipping record: {e}");
//!     }
//!     Err(e) => return Err(e),  // propagate everything else
//! }
//! # Ok(())
//! # }
//! ```
//!
//! ## Pattern matching on specific variants
//!
//! ```no_run
//! use sz_rust_sdk::prelude::*;
//!
//! # fn example(engine: &dyn SzEngine) -> SzResult<()> {
//! match engine.get_record("CUSTOMERS", "CUST001", None) {
//!     Ok(json) => println!("{json}"),
//!     Err(SzError::NotFound(_)) => println!("Record does not exist"),
//!     Err(SzError::UnknownDataSource(_)) => println!("Data source not registered"),
//!     Err(e) => return Err(e),
//! }
//! # Ok(())
//! # }
//! ```
//!
//! ## Polymorphic category checking with `ErrorCategory`
//!
//! Every error belongs to a hierarchy. [`SzError::is()`] checks whether
//! the error matches a category **or any of its subtypes**, so you can
//! write broad handlers without listing every variant:
//!
//! ```no_run
//! use sz_rust_sdk::prelude::*;
//!
//! # fn example(err: &SzError) {
//! // DatabaseTransient matches both its own category and the parent Retryable
//! let err = SzError::database_transient("Deadlock");
//! assert!(err.is(ErrorCategory::DatabaseTransient));
//! assert!(err.is(ErrorCategory::Retryable));
//! # }
//! ```
//!
//! ## Retry loop with backoff
//!
//! ```no_run
//! use sz_rust_sdk::prelude::*;
//! use std::thread;
//! use std::time::Duration;
//!
//! fn add_with_retry(
//!     engine: &dyn SzEngine,
//!     json: &str,
//!     max_retries: u32,
//! ) -> SzResult<String> {
//!     let mut attempt = 0;
//!     loop {
//!         match engine.add_record("CUSTOMERS", "1", json, None) {
//!             Ok(info) => return Ok(info),
//!             Err(ref e) if e.is_retryable() && attempt < max_retries => {
//!                 attempt += 1;
//!                 eprintln!("Retry {attempt}/{max_retries}: {e}");
//!                 thread::sleep(Duration::from_millis(100 * 2u64.pow(attempt)));
//!             }
//!             Err(e) => return Err(e),
//!         }
//!     }
//! }
//! ```
//!
//! ## Inspecting error details
//!
//! Every [`SzError`] carries the native Senzing error code and message:
//!
//! ```no_run
//! use sz_rust_sdk::prelude::*;
//!
//! fn log_senzing_error(err: &SzError) {
//!     eprintln!("Category: {}", err.category());
//!     eprintln!("Severity: {}", err.severity());
//!     eprintln!("Message:  {}", err.message());
//!     if let Some(code) = err.error_code() {
//!         eprintln!("Native code: {code}");
//!     }
//! }
//! ```
//!
//! # Handling Senzing errors inside mixed-error functions
//!
//! When a function calls both Senzing and non-Senzing operations (file I/O,
//! JSON parsing, HTTP, etc.), Rust's `?` operator needs a single error type
//! for the return — typically `Result<T, Box<dyn Error>>` or a custom enum.
//! The [`SzErrorInspect`] trait (automatically implemented for all error
//! types) walks the error chain to find and inspect any embedded `SzError`:
//!
//! ```no_run
//! use sz_rust_sdk::prelude::*;
//! use std::fs;
//!
//! fn load_from_file(
//!     engine: &dyn SzEngine,
//!     path: &str,
//! ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
//!     let data = fs::read_to_string(path)?;         // io::Error on failure
//!     engine.add_record("TEST", "1", &data, None)?;  // SzError on failure
//!     Ok(())
//! }
//!
//! # fn main() {
//! # let engine: Box<dyn SzEngine> = todo!();
//! match load_from_file(&*engine, "data.json") {
//!     Ok(()) => {}
//!     Err(ref e) if e.is_sz_retryable() => eprintln!("Retry: {e}"),
//!     Err(ref e) if e.is_sz_bad_input() => eprintln!("Bad input: {e}"),
//!     Err(ref e) if e.is_sz_unrecoverable() => eprintln!("Fatal: {e}"),
//!     Err(e) => eprintln!("Other error: {e}"),
//! }
//! # }
//! ```
//!
//! Use [`sz_error()`](SzErrorInspect::sz_error) to extract the underlying
//! `SzError` when you need full details:
//!
//! ```no_run
//! use sz_rust_sdk::prelude::*;
//!
//! fn log_error(err: &(dyn std::error::Error + 'static)) {
//!     match err.sz_error() {
//!         Some(sz) => {
//!             eprintln!("[{}] {}", sz.category(), sz.message());
//!             if let Some(code) = sz.error_code() {
//!                 eprintln!("  native code: {code}");
//!             }
//!         }
//!         None => eprintln!("Non-Senzing error: {err}"),
//!     }
//! }
//! ```

use std::ffi::{CStr, NulError};

/// Senzing SDK component for error reporting
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SzComponent {
    /// The engine component ([`crate::traits::SzEngine`]).
    Engine,
    /// The configuration component ([`crate::traits::SzConfig`]).
    Config,
    /// The configuration manager component ([`crate::traits::SzConfigManager`]).
    ConfigMgr,
    /// The diagnostic component ([`crate::traits::SzDiagnostic`]).
    Diagnostic,
    /// The product component ([`crate::traits::SzProduct`]).
    Product,
    /// The environment: the v5 process tier ([`crate::traits::SzEnvironment`]).
    Environment,
    /// A session: the v5 repository tier ([`crate::traits::SzSession`]).
    Session,
}

/// Error categories for hierarchy-based error handling.
///
/// Use these with [`SzError::is()`] or [`SzErrorInspect::is_sz()`] for
/// polymorphic error checking. The hierarchy means a `DatabaseTransient`
/// error matches both `ErrorCategory::DatabaseTransient` (specific) and
/// `ErrorCategory::Retryable` (parent). Check specific categories first,
/// then broader ones.
///
/// # Examples
///
/// ```no_run
/// use sz_rust_sdk::prelude::*;
///
/// # fn example(engine: &dyn SzEngine) {
/// if let Err(e) = engine.add_record("TEST", "1", "{}", None) {
///     if e.is(ErrorCategory::DatabaseTransient) {
///         eprintln!("Transient database issue, retry immediately");
///     } else if e.is(ErrorCategory::Retryable) {
///         eprintln!("Retryable error, retry with backoff");
///     } else if e.is(ErrorCategory::NotFound) {
///         eprintln!("Entity/record not found");
///     }
/// }
/// # }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCategory {
    // Base categories
    /// Invalid input (base category; parent of `NotFound` and `UnknownDataSource`).
    BadInput,
    /// The operation may succeed if retried (base category; parent of the
    /// database-connection-lost, database-transient and retry-timeout categories).
    Retryable,
    /// The environment cannot continue (base category; parent of `Database`,
    /// `License`, `NotInitialized` and `Unhandled`).
    Unrecoverable,

    // Specific types under BadInput
    /// The requested entity or record was not found (child of `BadInput`).
    NotFound,
    /// The data source is not registered (child of `BadInput`).
    UnknownDataSource,

    // Specific types under Retryable
    /// The database connection was lost (child of `Retryable`).
    DatabaseConnectionLost,
    /// A transient database error such as a deadlock (child of `Retryable`).
    DatabaseTransient,
    /// The retry timeout was exceeded (child of `Retryable`).
    RetryTimeoutExceeded,

    // Specific types under Unrecoverable
    /// A non-transient database error (child of `Unrecoverable`).
    Database,
    /// A license error (child of `Unrecoverable`).
    License,
    /// The SDK is not initialized (child of `Unrecoverable`).
    NotInitialized,
    /// An unhandled internal error (child of `Unrecoverable`).
    Unhandled,

    // Standalone types
    /// A configuration error (standalone category).
    Configuration,
    /// A configuration replace conflict (standalone category).
    ReplaceConflict,
    /// The environment has already been destroyed (standalone category).
    EnvironmentDestroyed,
    /// An unknown or unclassified error (standalone category).
    Unknown,

    // v5 session lifecycle (standalone categories)
    /// The session is closed, closing, or its handle is not valid (SENZ9818).
    SessionClosed,
    /// Too many sessions are open (SENZ9819, `PIPELINE.MAX_CONCURRENT_SESSIONS`).
    SessionCapReached,
    /// The session is faulted and refuses every call until it is closed (SENZ9824).
    SessionFaulted,
    /// A close or destroy from inside a call (or log callback) on the session (SENZ9820).
    CloseInCall,
}

/// Error context carried by each [`SzError`] variant.
///
/// Every `SzError` you receive from an SDK call contains an `ErrorContext`
/// with details from the native Senzing library. You access these through
/// the convenience methods on `SzError` itself — [`error_code()`](SzError::error_code),
/// [`message()`](SzError::message), [`component()`](SzError::component) — rather
/// than reading `ErrorContext` fields directly.
#[derive(Debug)]
pub struct ErrorContext {
    /// Human-readable error message
    pub message: String,
    /// Optional Senzing native error code
    pub code: Option<i64>,
    /// Optional SDK component that generated the error
    pub component: Option<SzComponent>,
    /// Optional underlying cause of this error
    pub source: Option<Box<dyn std::error::Error + Send + Sync>>,
}

impl ErrorContext {
    /// Creates a new ErrorContext with just a message
    pub fn new<S: Into<String>>(message: S) -> Self {
        Self {
            message: message.into(),
            code: None,
            component: None,
            source: None,
        }
    }

    /// Creates an ErrorContext with message, code, and component
    pub fn with_code<S: Into<String>>(message: S, code: i64, component: SzComponent) -> Self {
        Self {
            message: message.into(),
            code: Some(code),
            component: Some(component),
            source: None,
        }
    }

    /// Adds a source error to this context
    pub fn with_source<E>(mut self, source: E) -> Self
    where
        E: std::error::Error + Send + Sync + 'static,
    {
        self.source = Some(Box::new(source));
        self
    }
}

impl std::fmt::Display for ErrorContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)?;
        if let Some(code) = self.code {
            write!(f, " (code: {})", code)?;
        }
        Ok(())
    }
}

/// Result type alias for Senzing SDK operations
///
/// This is the standard Result type used throughout the Senzing Rust SDK.
/// All Senzing operations return `SzResult<T>` instead of `Result<T, SzError>`.
///
/// # Examples
///
/// ```no_run
/// use sz_rust_sdk::error::SzResult;
///
/// fn senzing_operation() -> SzResult<String> {
///     // Your Senzing operation here
///     Ok("Success".to_string())
/// }
/// ```
pub type SzResult<T> = Result<T, SzError>;

/// Extension trait for [`SzResult<T>`] providing error classification helpers.
///
/// These methods let you handle retryable errors inline without explicit
/// match arms. They operate on `SzResult` (i.e., `Result<T, SzError>`)
/// returned by SDK calls.
///
/// # Examples
///
/// ```no_run
/// use sz_rust_sdk::prelude::*;
///
/// # fn example(engine: &dyn SzEngine) -> SzResult<String> {
/// engine.add_record("TEST", "1", r#"{"NAME_FULL":"Test"}"#, None)
///     .or_retry(|e| {
///         eprintln!("Retrying due to: {e}");
///         engine.add_record("TEST", "1", r#"{"NAME_FULL":"Test"}"#, None)
///     })
/// # }
/// ```
pub trait SzResultExt<T> {
    /// If the error is retryable, call the provided closure; otherwise propagate the error.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::prelude::*;
    ///
    /// # fn example(engine: &dyn SzEngine) -> SzResult<String> {
    /// engine.add_record("TEST", "1", "{}", None)
    ///     .or_retry(|e| {
    ///         eprintln!("Retrying: {e}");
    ///         engine.add_record("TEST", "1", "{}", None)
    ///     })
    /// # }
    /// ```
    fn or_retry<F>(self, f: F) -> SzResult<T>
    where
        F: FnOnce(SzError) -> SzResult<T>;

    /// Maps retryable errors using the provided function, propagates non-retryable errors.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::prelude::*;
    ///
    /// # fn example(engine: &dyn SzEngine) -> SzResult<String> {
    /// engine.add_record("TEST", "1", "{}", None)
    ///     .map_retryable(|e| {
    ///         eprintln!("Will retry: {e}");
    ///         engine.add_record("TEST", "1", "{}", None)
    ///     })
    /// # }
    /// ```
    fn map_retryable<F>(self, f: F) -> SzResult<T>
    where
        F: FnOnce(SzError) -> SzResult<T>;

    /// Returns `Ok(None)` for retryable errors, `Err` for non-retryable errors.
    ///
    /// Useful for filtering retryable errors out of a processing loop.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::prelude::*;
    ///
    /// # fn example(engine: &dyn SzEngine) {
    /// match engine.add_record("TEST", "1", "{}", None).filter_retryable() {
    ///     Ok(Some(info)) => println!("Success: {info}"),
    ///     Ok(None) => println!("Retryable error, will retry"),
    ///     Err(e) => println!("Fatal error: {e}"),
    /// }
    /// # }
    /// ```
    fn filter_retryable(self) -> Result<Option<T>, SzError>;

    /// Returns true if the result is an error and that error is retryable
    fn is_retryable_error(&self) -> bool;

    /// Returns true if the result is an error and that error is unrecoverable
    fn is_unrecoverable_error(&self) -> bool;

    /// Returns true if the result is an error and that error is bad input
    fn is_bad_input_error(&self) -> bool;
}

impl<T> SzResultExt<T> for SzResult<T> {
    fn or_retry<F>(self, f: F) -> SzResult<T>
    where
        F: FnOnce(SzError) -> SzResult<T>,
    {
        match self {
            Ok(value) => Ok(value),
            Err(e) if e.is_retryable() => f(e),
            Err(e) => Err(e),
        }
    }

    fn map_retryable<F>(self, f: F) -> SzResult<T>
    where
        F: FnOnce(SzError) -> SzResult<T>,
    {
        self.or_retry(f)
    }

    fn filter_retryable(self) -> Result<Option<T>, SzError> {
        match self {
            Ok(value) => Ok(Some(value)),
            Err(e) if e.is_retryable() => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn is_retryable_error(&self) -> bool {
        matches!(self, Err(e) if e.is_retryable())
    }

    fn is_unrecoverable_error(&self) -> bool {
        matches!(self, Err(e) if e.is_unrecoverable())
    }

    fn is_bad_input_error(&self) -> bool {
        matches!(self, Err(e) if e.is_bad_input())
    }
}

/// Inspect any error chain for an embedded [`SzError`].
///
/// Automatically implemented for every type that implements
/// `std::error::Error + 'static`, including `Box<dyn Error>`,
/// `anyhow::Error`, and custom error enums. The methods walk the
/// [`source()`](std::error::Error::source) chain, find the first
/// `SzError` (if any), and expose its classification — no manual
/// downcasting required.
///
/// # Examples
///
/// ## Senzing-only functions
///
/// When every call returns `SzResult`, you can use the native methods
/// directly. `SzErrorInspect` also works here (it finds the `SzError`
/// immediately since there is no wrapping), but the native methods
/// are equivalent:
///
/// ```no_run
/// use sz_rust_sdk::prelude::*;
/// use std::thread;
/// use std::time::Duration;
///
/// fn add_with_retry(
///     engine: &dyn SzEngine,
///     record_json: &str,
///     max_retries: u32,
/// ) -> SzResult<String> {
///     let mut attempt = 0;
///     loop {
///         match engine.add_record("CUSTOMERS", "1", record_json, None) {
///             Ok(info) => return Ok(info),
///             Err(ref e) if e.is_retryable() && attempt < max_retries => {
///                 attempt += 1;
///                 let delay = Duration::from_millis(100 * 2u64.pow(attempt));
///                 eprintln!("Retryable (attempt {attempt}/{max_retries}): {e}");
///                 thread::sleep(delay);
///             }
///             Err(e) => return Err(e),
///         }
///     }
/// }
/// ```
///
/// ## Functions that mix Senzing with other error types
///
/// When a function calls both Senzing and non-Senzing operations, Rust's
/// `?` operator needs a single error type for the return. The standard
/// approach is `Result<T, Box<dyn Error>>` (or `anyhow::Result<T>`, or a
/// custom enum — whatever the application already uses). `SzErrorInspect`
/// works on all of them:
///
/// ```no_run
/// use sz_rust_sdk::prelude::*;
/// use std::fs;
///
/// /// Load records from a JSON file into the Senzing repository.
/// fn load_from_file(
///     engine: &dyn SzEngine,
///     path: &str,
/// ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
///     let data = fs::read_to_string(path)?;         // io::Error on failure
///     let records: Vec<serde_json::Value> =
///         serde_json::from_str(&data)?;              // serde::Error on failure
///
///     for record in &records {
///         let id = record["RECORD_ID"].as_str().unwrap_or("unknown");
///         let json = serde_json::to_string(record)?; // serde::Error
///         engine.add_record("CUSTOMERS", id, &json, None)?; // SzError
///     }
///     Ok(())
/// }
///
/// # fn main() {
/// # let engine: Box<dyn SzEngine> = todo!();
/// // At the call site, SzErrorInspect methods work on any error in the chain.
/// // They return false for io::Error, serde::Error, or anything that isn't
/// // a Senzing error.
/// match load_from_file(&*engine, "records.json") {
///     Ok(()) => println!("All records loaded"),
///     Err(ref e) if e.is_sz_retryable() => {
///         eprintln!("Transient Senzing error, retry: {e}");
///     }
///     Err(ref e) if e.is_sz(ErrorCategory::NotFound) => {
///         eprintln!("Entity not found: {e}");
///     }
///     Err(ref e) if e.is_sz_unrecoverable() => {
///         eprintln!("Unrecoverable Senzing error: {e}");
///     }
///     Err(e) => eprintln!("Error: {e}"),
/// }
/// # }
/// ```
///
/// ## Extracting the `SzError` for detailed inspection
///
/// Use [`sz_error()`](SzErrorInspect::sz_error) to get the underlying
/// `SzError` reference, then inspect its error code, message, severity,
/// or full category hierarchy:
///
/// ```no_run
/// use sz_rust_sdk::prelude::*;
///
/// fn handle_error(err: &(dyn std::error::Error + 'static)) {
///     match err.sz_error() {
///         Some(sz) => {
///             eprintln!("Senzing error [{}]: {}", sz.category(), sz.message());
///             eprintln!("  Severity: {}", sz.severity());
///             if let Some(code) = sz.error_code() {
///                 eprintln!("  Native code: {code}");
///             }
///         }
///         None => eprintln!("Non-Senzing error: {err}"),
///     }
/// }
/// ```
///
/// ## Granular classification with `is_sz(ErrorCategory)`
///
/// [`is_sz()`](SzErrorInspect::is_sz) checks the full hierarchy — a
/// `DatabaseTransient` error matches both `ErrorCategory::DatabaseTransient`
/// and its parent `ErrorCategory::Retryable`. Check specific types first,
/// then broader categories:
///
/// ```no_run
/// use sz_rust_sdk::prelude::*;
///
/// fn classify(err: &(dyn std::error::Error + 'static)) -> &'static str {
///     if err.is_sz(ErrorCategory::DatabaseConnectionLost) {
///         "database connection lost — check connectivity"
///     } else if err.is_sz(ErrorCategory::DatabaseTransient) {
///         "transient database issue — retry immediately"
///     } else if err.is_sz(ErrorCategory::Retryable) {
///         "retryable — retry with backoff"
///     } else if err.is_sz(ErrorCategory::NotFound) {
///         "entity not found — check record ID"
///     } else if err.is_sz(ErrorCategory::BadInput) {
///         "invalid input — fix request data"
///     } else if err.is_sz(ErrorCategory::License) {
///         "license error — check Senzing license"
///     } else if err.is_sz(ErrorCategory::Unrecoverable) {
///         "unrecoverable — reinitialize the SDK"
///     } else {
///         "non-Senzing error"
///     }
/// }
/// ```
///
/// ## Custom error enum
///
/// Any error type that implements `std::error::Error` and returns the
/// inner `SzError` from `source()` works automatically:
///
/// ```no_run
/// use sz_rust_sdk::prelude::*;
///
/// #[derive(Debug)]
/// enum AppError {
///     Senzing(SzError),
///     Io(std::io::Error),
/// }
///
/// impl std::fmt::Display for AppError {
///     fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
///         match self {
///             Self::Senzing(e) => write!(f, "senzing: {e}"),
///             Self::Io(e) => write!(f, "io: {e}"),
///         }
///     }
/// }
///
/// impl std::error::Error for AppError {
///     fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
///         match self {
///             Self::Senzing(e) => Some(e),
///             Self::Io(e) => Some(e),
///         }
///     }
/// }
///
/// let err = AppError::Senzing(SzError::database_transient("Deadlock"));
/// assert!(err.is_sz_retryable());
/// assert!(err.is_sz(ErrorCategory::DatabaseTransient));
///
/// let err = AppError::Io(std::io::Error::new(
///     std::io::ErrorKind::NotFound, "file missing"
/// ));
/// assert!(!err.is_sz_retryable());
/// assert!(err.sz_error().is_none());
/// ```
pub trait SzErrorInspect {
    /// Returns a reference to the first [`SzError`] found in the error chain,
    /// or `None` if no `SzError` is present.
    ///
    /// This is the foundation method that all other `SzErrorInspect` methods
    /// build upon. Use it when you need direct access to the `SzError` for
    /// detailed inspection (error code, message, component, hierarchy).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::prelude::*;
    ///
    /// let err = SzError::license("License expired");
    /// let boxed: Box<dyn std::error::Error + Send + Sync> = Box::new(err);
    ///
    /// // Extract the SzError from the Box
    /// let sz = boxed.sz_error().expect("should contain an SzError");
    /// assert!(sz.is_license());
    /// assert_eq!(sz.severity(), "critical");
    /// ```
    fn sz_error(&self) -> Option<&SzError>;

    /// Returns `true` if the chain contains a retryable [`SzError`].
    ///
    /// Retryable errors are temporary failures where the same operation may
    /// succeed if attempted again. This includes:
    /// - [`SzError::Retryable`] — generic retryable error
    /// - [`SzError::DatabaseConnectionLost`] — database connection dropped
    /// - [`SzError::DatabaseTransient`] — deadlocks, lock timeouts, etc.
    /// - [`SzError::RetryTimeoutExceeded`] — retry budget exhausted
    ///
    /// Returns `false` if no `SzError` exists in the chain, or if the
    /// `SzError` is not retryable.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::prelude::*;
    ///
    /// // Retryable Senzing error
    /// let err = SzError::database_transient("Deadlock");
    /// assert!(err.is_sz_retryable());
    ///
    /// // Non-retryable Senzing error
    /// let err = SzError::not_found("Entity 42");
    /// assert!(!err.is_sz_retryable());
    ///
    /// // Non-Senzing error
    /// let err = std::io::Error::new(std::io::ErrorKind::BrokenPipe, "pipe broke");
    /// assert!(!err.is_sz_retryable());
    /// ```
    fn is_sz_retryable(&self) -> bool {
        self.sz_error().is_some_and(|e| e.is_retryable())
    }

    /// Returns `true` if the chain contains an unrecoverable [`SzError`].
    ///
    /// Unrecoverable errors indicate the SDK is in a broken state and
    /// typically requires reinitialization. This includes:
    /// - [`SzError::Unrecoverable`] — generic unrecoverable error
    /// - [`SzError::Database`] — permanent database failure (schema errors, corruption)
    /// - [`SzError::License`] — license expired or invalid
    /// - [`SzError::NotInitialized`] — SDK not initialized
    /// - [`SzError::Unhandled`] — unexpected internal error
    ///
    /// Returns `false` if no `SzError` exists in the chain, or if the
    /// `SzError` is not unrecoverable.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::prelude::*;
    ///
    /// let err = SzError::license("License expired");
    /// assert!(err.is_sz_unrecoverable());
    ///
    /// let err = SzError::database_transient("Deadlock");
    /// assert!(!err.is_sz_unrecoverable());  // retryable, not unrecoverable
    /// ```
    fn is_sz_unrecoverable(&self) -> bool {
        self.sz_error().is_some_and(|e| e.is_unrecoverable())
    }

    /// Returns `true` if the chain contains a bad-input [`SzError`].
    ///
    /// Bad input errors indicate the caller provided invalid data. This
    /// includes:
    /// - [`SzError::BadInput`] — generic invalid input
    /// - [`SzError::NotFound`] — entity or record not found
    /// - [`SzError::UnknownDataSource`] — unregistered data source name
    ///
    /// Returns `false` if no `SzError` exists in the chain, or if the
    /// `SzError` is not a bad-input error.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::prelude::*;
    ///
    /// let err = SzError::unknown_data_source("FAKE_SOURCE");
    /// assert!(err.is_sz_bad_input());
    ///
    /// let err = SzError::configuration("Bad config");
    /// assert!(!err.is_sz_bad_input());  // configuration, not bad input
    /// ```
    fn is_sz_bad_input(&self) -> bool {
        self.sz_error().is_some_and(|e| e.is_bad_input())
    }

    /// Returns `true` if the chain contains an [`SzError`] matching the
    /// given [`ErrorCategory`].
    ///
    /// This is the most flexible inspection method. It delegates to
    /// [`SzError::is()`], which checks the full error hierarchy. A
    /// `DatabaseTransient` error matches both `ErrorCategory::DatabaseTransient`
    /// (its specific type) and `ErrorCategory::Retryable` (its parent category).
    ///
    /// Returns `false` if no `SzError` exists in the chain, or if the
    /// `SzError` does not match the category.
    ///
    /// # Available categories
    ///
    /// | Category | Parent | Matches |
    /// |---|---|---|
    /// | `BadInput` | — | `BadInput`, `NotFound`, `UnknownDataSource` |
    /// | `NotFound` | `BadInput` | `NotFound` only |
    /// | `UnknownDataSource` | `BadInput` | `UnknownDataSource` only |
    /// | `Retryable` | — | `Retryable`, `DatabaseConnectionLost`, `DatabaseTransient`, `RetryTimeoutExceeded` |
    /// | `DatabaseConnectionLost` | `Retryable` | `DatabaseConnectionLost` only |
    /// | `DatabaseTransient` | `Retryable` | `DatabaseTransient` only |
    /// | `RetryTimeoutExceeded` | `Retryable` | `RetryTimeoutExceeded` only |
    /// | `Unrecoverable` | — | `Unrecoverable`, `Database`, `License`, `NotInitialized`, `Unhandled` |
    /// | `Database` | `Unrecoverable` | `Database` only |
    /// | `License` | `Unrecoverable` | `License` only |
    /// | `NotInitialized` | `Unrecoverable` | `NotInitialized` only |
    /// | `Unhandled` | `Unrecoverable` | `Unhandled` only |
    /// | `Configuration` | — | `Configuration` only |
    /// | `ReplaceConflict` | — | `ReplaceConflict` only |
    /// | `EnvironmentDestroyed` | — | `EnvironmentDestroyed` only |
    /// | `Unknown` | — | `Unknown` only |
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::prelude::*;
    ///
    /// let err = SzError::database_transient("Deadlock");
    ///
    /// // Exact match
    /// assert!(err.is_sz(ErrorCategory::DatabaseTransient));
    ///
    /// // Parent category match
    /// assert!(err.is_sz(ErrorCategory::Retryable));
    ///
    /// // Not in this hierarchy
    /// assert!(!err.is_sz(ErrorCategory::BadInput));
    /// assert!(!err.is_sz(ErrorCategory::Unrecoverable));
    /// ```
    fn is_sz(&self, category: ErrorCategory) -> bool {
        self.sz_error().is_some_and(|e| e.is(category))
    }
}

impl<E: std::error::Error + 'static> SzErrorInspect for E {
    fn sz_error(&self) -> Option<&SzError> {
        SzError::find_in_chain(self)
    }
}

impl SzErrorInspect for dyn std::error::Error + 'static {
    fn sz_error(&self) -> Option<&SzError> {
        SzError::find_in_chain(self)
    }
}

impl SzErrorInspect for dyn std::error::Error + Send + 'static {
    fn sz_error(&self) -> Option<&SzError> {
        SzError::find_in_chain(self)
    }
}

impl SzErrorInspect for dyn std::error::Error + Send + Sync + 'static {
    fn sz_error(&self) -> Option<&SzError> {
        SzError::find_in_chain(self)
    }
}

/// The error type returned by all Senzing SDK operations.
///
/// Every SDK method returns [`SzResult<T>`], which is `Result<T, SzError>`.
/// Each variant maps to a specific category of failure from the native
/// Senzing library — see the [module documentation](crate::error) for
/// a guide to handling these errors.
///
/// # Handling errors
///
/// You can match on specific variants, use the boolean classification
/// methods ([`is_retryable()`](SzError::is_retryable),
/// [`is_bad_input()`](SzError::is_bad_input), etc.), or use
/// [`is()`](SzError::is) for polymorphic hierarchy checks.
///
/// This enum is `#[non_exhaustive]`, so always include a catch-all arm:
///
/// # Examples
///
/// ```no_run
/// use sz_rust_sdk::prelude::*;
///
/// # fn example(engine: &dyn SzEngine) -> SzResult<()> {
/// match engine.get_record("CUSTOMERS", "CUST001", None) {
///     Ok(json) => println!("{json}"),
///     Err(SzError::NotFound(_)) => println!("Record does not exist"),
///     Err(SzError::UnknownDataSource(_)) => println!("Data source not registered"),
///     Err(e) if e.is_retryable() => println!("Temporary failure, retry: {e}"),
///     // Always include catch-all for non-exhaustive enums
///     Err(e) => return Err(e),
/// }
/// # Ok(())
/// # }
#[derive(Debug)]
#[non_exhaustive]
pub enum SzError {
    /// Errors related to invalid input parameters
    BadInput(ErrorContext),

    /// Configuration-related errors
    Configuration(ErrorContext),

    /// Database operation errors
    Database(ErrorContext),

    /// License-related errors
    License(ErrorContext),

    /// Resource not found errors
    NotFound(ErrorContext),

    /// Errors that indicate the operation should be retried
    Retryable(ErrorContext),

    /// Unrecoverable errors that require reinitialization
    Unrecoverable(ErrorContext),

    /// Unknown or unexpected errors
    Unknown(ErrorContext),

    /// System not initialized errors
    NotInitialized(ErrorContext),

    /// Database connection lost errors
    DatabaseConnectionLost(ErrorContext),

    /// Database transient errors (e.g., deadlocks)
    DatabaseTransient(ErrorContext),

    /// Replace conflict errors
    ReplaceConflict(ErrorContext),

    /// Retry timeout exceeded errors
    RetryTimeoutExceeded(ErrorContext),

    /// Unhandled errors
    Unhandled(ErrorContext),

    /// Unknown data source errors
    UnknownDataSource(ErrorContext),

    /// Environment has been destroyed
    ///
    /// Corresponds to SzEnvironmentDestroyedException in C# SDK.
    /// This error occurs when attempting to use an environment that has already
    /// been destroyed.
    EnvironmentDestroyed(ErrorContext),

    /// The session is closed, closing, or its handle is not valid (SENZ9818). Every object derived
    /// from a session (engine, config manager, diagnostic, export) returns it once the session
    /// was closed, dropped, or closed by the environment's destroy.
    SessionClosed(ErrorContext),

    /// Too many sessions are open at once (SENZ9819, `PIPELINE.MAX_CONCURRENT_SESSIONS`).
    SessionCapReached(ErrorContext),

    /// The session is faulted (SENZ9824): it refuses every call until it is closed. (A close that
    /// timed out with a call still in flight, SENZ9833, is [`SzError::Retryable`]: close again.)
    SessionFaulted(ErrorContext),

    /// A session close or environment destroy was made from inside a call on that session, such
    /// as from a log callback (SENZ9820). The close is deferred: the session closes when the
    /// outermost call exits.
    CloseInCall(ErrorContext),

    /// FFI-related errors
    Ffi(ErrorContext),

    /// JSON serialization/deserialization errors
    Json(serde_json::Error),

    /// String conversion errors (C string handling)
    StringConversion(NulError),
}

// Manual implementation of Display and Error traits
impl std::fmt::Display for SzError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadInput(ctx) => write!(f, "Bad input: {}", ctx),
            Self::Configuration(ctx) => write!(f, "Configuration error: {}", ctx),
            Self::Database(ctx) => write!(f, "Database error: {}", ctx),
            Self::License(ctx) => write!(f, "License error: {}", ctx),
            Self::NotFound(ctx) => write!(f, "Not found: {}", ctx),
            Self::Retryable(ctx) => write!(f, "Retryable error: {}", ctx),
            Self::Unrecoverable(ctx) => write!(f, "Unrecoverable error: {}", ctx),
            Self::Unknown(ctx) => write!(f, "Unknown error: {}", ctx),
            Self::NotInitialized(ctx) => write!(f, "Not initialized: {}", ctx),
            Self::DatabaseConnectionLost(ctx) => write!(f, "Database connection lost: {}", ctx),
            Self::DatabaseTransient(ctx) => write!(f, "Database transient error: {}", ctx),
            Self::ReplaceConflict(ctx) => write!(f, "Replace conflict: {}", ctx),
            Self::RetryTimeoutExceeded(ctx) => write!(f, "Retry timeout exceeded: {}", ctx),
            Self::Unhandled(ctx) => write!(f, "Unhandled error: {}", ctx),
            Self::UnknownDataSource(ctx) => write!(f, "Unknown data source: {}", ctx),
            Self::EnvironmentDestroyed(ctx) => write!(f, "Environment destroyed: {}", ctx),
            Self::SessionClosed(ctx) => write!(f, "Session closed: {}", ctx),
            Self::SessionCapReached(ctx) => write!(f, "Session cap reached: {}", ctx),
            Self::SessionFaulted(ctx) => write!(f, "Session faulted: {}", ctx),
            Self::CloseInCall(ctx) => write!(f, "Close in call: {}", ctx),
            Self::Ffi(ctx) => write!(f, "FFI error: {}", ctx),
            Self::Json(e) => write!(f, "JSON error: {}", e),
            Self::StringConversion(e) => write!(f, "String conversion error: {}", e),
        }
    }
}

impl std::error::Error for SzError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::BadInput(ctx)
            | Self::Configuration(ctx)
            | Self::Database(ctx)
            | Self::License(ctx)
            | Self::NotFound(ctx)
            | Self::Retryable(ctx)
            | Self::Unrecoverable(ctx)
            | Self::Unknown(ctx)
            | Self::NotInitialized(ctx)
            | Self::DatabaseConnectionLost(ctx)
            | Self::DatabaseTransient(ctx)
            | Self::ReplaceConflict(ctx)
            | Self::RetryTimeoutExceeded(ctx)
            | Self::Unhandled(ctx)
            | Self::UnknownDataSource(ctx)
            | Self::EnvironmentDestroyed(ctx)
            | Self::SessionClosed(ctx)
            | Self::SessionCapReached(ctx)
            | Self::SessionFaulted(ctx)
            | Self::CloseInCall(ctx)
            | Self::Ffi(ctx) => ctx.source.as_ref().map(|e| &**e as &dyn std::error::Error),
            Self::Json(e) => Some(e),
            Self::StringConversion(e) => Some(e),
        }
    }
}

// Implement From for automatic conversions
impl From<serde_json::Error> for SzError {
    fn from(err: serde_json::Error) -> Self {
        Self::Json(err)
    }
}

impl From<NulError> for SzError {
    fn from(err: NulError) -> Self {
        Self::StringConversion(err)
    }
}

impl SzError {
    // ========================================================================
    // Error Construction
    //
    // These constructors are used internally by the SDK to create errors
    // from native Senzing error codes. They are public for use in tests
    // and edge cases, but SDK consumers typically receive errors from
    // SDK method calls rather than constructing them directly.
    // ========================================================================

    /// Creates a new BadInput error
    pub fn bad_input<S: Into<String>>(message: S) -> Self {
        Self::BadInput(ErrorContext::new(message))
    }

    /// Creates a new Configuration error
    pub fn configuration<S: Into<String>>(message: S) -> Self {
        Self::Configuration(ErrorContext::new(message))
    }

    /// Creates a new Database error
    pub fn database<S: Into<String>>(message: S) -> Self {
        Self::Database(ErrorContext::new(message))
    }

    /// Creates a new License error
    pub fn license<S: Into<String>>(message: S) -> Self {
        Self::License(ErrorContext::new(message))
    }

    /// Creates a new NotFound error
    pub fn not_found<S: Into<String>>(message: S) -> Self {
        Self::NotFound(ErrorContext::new(message))
    }

    /// Creates a new Retryable error
    pub fn retryable<S: Into<String>>(message: S) -> Self {
        Self::Retryable(ErrorContext::new(message))
    }

    /// Creates a new Unrecoverable error
    pub fn unrecoverable<S: Into<String>>(message: S) -> Self {
        Self::Unrecoverable(ErrorContext::new(message))
    }

    /// Creates a new Unknown error
    pub fn unknown<S: Into<String>>(message: S) -> Self {
        Self::Unknown(ErrorContext::new(message))
    }

    /// Creates a new FFI error
    pub fn ffi<S: Into<String>>(message: S) -> Self {
        Self::Ffi(ErrorContext::new(message))
    }

    /// Creates a new NotInitialized error
    pub fn not_initialized<S: Into<String>>(message: S) -> Self {
        Self::NotInitialized(ErrorContext::new(message))
    }

    /// Creates a new DatabaseConnectionLost error
    pub fn database_connection_lost<S: Into<String>>(message: S) -> Self {
        Self::DatabaseConnectionLost(ErrorContext::new(message))
    }

    /// Creates a new DatabaseTransient error
    pub fn database_transient<S: Into<String>>(message: S) -> Self {
        Self::DatabaseTransient(ErrorContext::new(message))
    }

    /// Creates a new ReplaceConflict error
    pub fn replace_conflict<S: Into<String>>(message: S) -> Self {
        Self::ReplaceConflict(ErrorContext::new(message))
    }

    /// Creates a new RetryTimeoutExceeded error
    pub fn retry_timeout_exceeded<S: Into<String>>(message: S) -> Self {
        Self::RetryTimeoutExceeded(ErrorContext::new(message))
    }

    /// Creates a new Unhandled error
    pub fn unhandled<S: Into<String>>(message: S) -> Self {
        Self::Unhandled(ErrorContext::new(message))
    }

    /// Creates a new UnknownDataSource error
    pub fn unknown_data_source<S: Into<String>>(message: S) -> Self {
        Self::UnknownDataSource(ErrorContext::new(message))
    }

    /// Creates a new EnvironmentDestroyed error
    pub fn environment_destroyed<S: Into<String>>(message: S) -> Self {
        Self::EnvironmentDestroyed(ErrorContext::new(message))
    }

    /// Creates a new SessionClosed error
    pub fn session_closed<S: Into<String>>(message: S) -> Self {
        Self::SessionClosed(ErrorContext::new(message))
    }

    /// Prefixes the message with the session it came from (`session [name]: ...`).
    pub(crate) fn in_session(mut self, name: &str) -> Self {
        if let Some(ctx) = self.context_mut() {
            ctx.message = format!("session [{name}]: {}", ctx.message);
        }
        self
    }

    fn context_mut(&mut self) -> Option<&mut ErrorContext> {
        match self {
            Self::BadInput(ctx)
            | Self::Configuration(ctx)
            | Self::Database(ctx)
            | Self::License(ctx)
            | Self::NotFound(ctx)
            | Self::Retryable(ctx)
            | Self::Unrecoverable(ctx)
            | Self::Unknown(ctx)
            | Self::NotInitialized(ctx)
            | Self::DatabaseConnectionLost(ctx)
            | Self::DatabaseTransient(ctx)
            | Self::ReplaceConflict(ctx)
            | Self::RetryTimeoutExceeded(ctx)
            | Self::Unhandled(ctx)
            | Self::UnknownDataSource(ctx)
            | Self::EnvironmentDestroyed(ctx)
            | Self::SessionClosed(ctx)
            | Self::SessionCapReached(ctx)
            | Self::SessionFaulted(ctx)
            | Self::CloseInCall(ctx)
            | Self::Ffi(ctx) => Some(ctx),
            Self::Json(_) | Self::StringConversion(_) => None,
        }
    }

    // ========================================================================
    // Error Chain Inspection - Static Methods
    // ========================================================================

    /// Finds the first [`SzError`] in an error's [`source()`](std::error::Error::source) chain.
    ///
    /// Checks the error itself first via `downcast_ref`,
    /// then iteratively walks the `source()` chain. Returns `None` if no
    /// `SzError` is found anywhere in the chain.
    ///
    /// # When to use this vs `SzErrorInspect`
    ///
    /// In most cases, prefer the [`SzErrorInspect`] trait methods
    /// (`is_sz_retryable()`, `sz_error()`, etc.) — they call this internally
    /// and provide a cleaner API. Use `find_in_chain` directly when you have
    /// a bare `&dyn Error` reference and the trait is not in scope, or in
    /// generic contexts where the trait bound is awkward.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::error::SzError;
    ///
    /// // No SzError in an io::Error
    /// let io_err: Box<dyn std::error::Error> =
    ///     Box::new(std::io::Error::new(std::io::ErrorKind::NotFound, "missing"));
    /// assert!(SzError::find_in_chain(io_err.as_ref()).is_none());
    ///
    /// // SzError found directly
    /// let sz_err: Box<dyn std::error::Error> =
    ///     Box::new(SzError::database_transient("Deadlock"));
    /// let found = SzError::find_in_chain(sz_err.as_ref()).unwrap();
    /// assert!(found.is_retryable());
    /// assert_eq!(found.category(), "database_transient");
    /// ```
    pub fn find_in_chain<'a>(err: &'a (dyn std::error::Error + 'static)) -> Option<&'a SzError> {
        // Check the error itself
        if let Some(sz) = err.downcast_ref::<SzError>() {
            return Some(sz);
        }
        // Walk the source chain
        let mut source = err.source();
        while let Some(err) = source {
            if let Some(sz) = err.downcast_ref::<SzError>() {
                return Some(sz);
            }
            source = err.source();
        }
        None
    }

    // ========================================================================
    // Error Inspection - Helper Methods
    // ========================================================================

    /// Returns the native Senzing error code, if available.
    ///
    /// Most errors returned by the SDK carry the numeric code from
    /// `getLastExceptionCode()`. Use this for logging, metrics, or
    /// when you need to look up a specific code in the Senzing
    /// documentation.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::prelude::*;
    ///
    /// # fn example(engine: &dyn SzEngine) {
    /// if let Err(e) = engine.add_record("TEST", "1", "{}", None) {
    ///     if let Some(code) = e.error_code() {
    ///         eprintln!("Senzing error code {code}: {e}");
    ///     }
    /// }
    /// # }
    pub fn error_code(&self) -> Option<i64> {
        match self {
            Self::BadInput(ctx)
            | Self::Configuration(ctx)
            | Self::Database(ctx)
            | Self::License(ctx)
            | Self::NotFound(ctx)
            | Self::Retryable(ctx)
            | Self::Unrecoverable(ctx)
            | Self::Unknown(ctx)
            | Self::NotInitialized(ctx)
            | Self::DatabaseConnectionLost(ctx)
            | Self::DatabaseTransient(ctx)
            | Self::ReplaceConflict(ctx)
            | Self::RetryTimeoutExceeded(ctx)
            | Self::Unhandled(ctx)
            | Self::UnknownDataSource(ctx)
            | Self::EnvironmentDestroyed(ctx)
            | Self::SessionClosed(ctx)
            | Self::SessionCapReached(ctx)
            | Self::SessionFaulted(ctx)
            | Self::CloseInCall(ctx)
            | Self::Ffi(ctx) => ctx.code,
            Self::Json(_) | Self::StringConversion(_) => None,
        }
    }

    /// Returns the SDK component that generated this error.
    ///
    /// Indicates which Senzing subsystem (Engine, Config, ConfigMgr,
    /// Diagnostic, Product) produced the error. Useful for targeted
    /// logging or diagnostics.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::prelude::*;
    /// use sz_rust_sdk::error::SzComponent;
    ///
    /// # fn example(engine: &dyn SzEngine) {
    /// if let Err(e) = engine.add_record("TEST", "1", "{}", None) {
    ///     if let Some(component) = e.component() {
    ///         eprintln!("Error from {:?}: {e}", component);
    ///     }
    /// }
    /// # }
    pub fn component(&self) -> Option<SzComponent> {
        match self {
            Self::BadInput(ctx)
            | Self::Configuration(ctx)
            | Self::Database(ctx)
            | Self::License(ctx)
            | Self::NotFound(ctx)
            | Self::Retryable(ctx)
            | Self::Unrecoverable(ctx)
            | Self::Unknown(ctx)
            | Self::NotInitialized(ctx)
            | Self::DatabaseConnectionLost(ctx)
            | Self::DatabaseTransient(ctx)
            | Self::ReplaceConflict(ctx)
            | Self::RetryTimeoutExceeded(ctx)
            | Self::Unhandled(ctx)
            | Self::UnknownDataSource(ctx)
            | Self::EnvironmentDestroyed(ctx)
            | Self::SessionClosed(ctx)
            | Self::SessionCapReached(ctx)
            | Self::SessionFaulted(ctx)
            | Self::CloseInCall(ctx)
            | Self::Ffi(ctx) => ctx.component,
            Self::Json(_) | Self::StringConversion(_) => None,
        }
    }

    /// Returns the error message without the error type prefix.
    ///
    /// This gives you the raw message from the native Senzing library,
    /// without the "Bad input: " or "Database error: " prefix that
    /// [`Display`](std::fmt::Display) adds.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::prelude::*;
    ///
    /// # fn example(engine: &dyn SzEngine) {
    /// if let Err(e) = engine.get_record("TEST", "MISSING", None) {
    ///     eprintln!("message: {}", e.message());
    ///     eprintln!("display: {e}");  // includes type prefix
    /// }
    /// # }
    pub fn message(&self) -> &str {
        match self {
            Self::BadInput(ctx)
            | Self::Configuration(ctx)
            | Self::Database(ctx)
            | Self::License(ctx)
            | Self::NotFound(ctx)
            | Self::Retryable(ctx)
            | Self::Unrecoverable(ctx)
            | Self::Unknown(ctx)
            | Self::NotInitialized(ctx)
            | Self::DatabaseConnectionLost(ctx)
            | Self::DatabaseTransient(ctx)
            | Self::ReplaceConflict(ctx)
            | Self::RetryTimeoutExceeded(ctx)
            | Self::Unhandled(ctx)
            | Self::UnknownDataSource(ctx)
            | Self::EnvironmentDestroyed(ctx)
            | Self::SessionClosed(ctx)
            | Self::SessionCapReached(ctx)
            | Self::SessionFaulted(ctx)
            | Self::CloseInCall(ctx)
            | Self::Ffi(ctx) => &ctx.message,
            Self::Json(_) => "JSON error",
            Self::StringConversion(_) => "String conversion error",
        }
    }

    /// Returns true if this error indicates the operation should be retried
    ///
    /// This includes Retryable and its subtypes:
    /// - DatabaseConnectionLost
    /// - DatabaseTransient
    /// - RetryTimeoutExceeded
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::error::SzError;
    ///
    /// let error = SzError::database_connection_lost("Connection lost");
    /// assert!(error.is_retryable());
    /// ```
    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            SzError::Retryable(_)
                | SzError::DatabaseConnectionLost(_)
                | SzError::DatabaseTransient(_)
                | SzError::RetryTimeoutExceeded(_)
        )
    }

    /// Returns true if this error is unrecoverable
    ///
    /// This includes Unrecoverable and its subtypes:
    /// - Database
    /// - License
    /// - NotInitialized
    /// - Unhandled
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::error::SzError;
    ///
    /// let error = SzError::license("License expired");
    /// assert!(error.is_unrecoverable());
    /// ```
    pub fn is_unrecoverable(&self) -> bool {
        matches!(
            self,
            SzError::Unrecoverable(_)
                | SzError::Database(_)
                | SzError::License(_)
                | SzError::NotInitialized(_)
                | SzError::Unhandled(_)
        )
    }

    /// Returns true if this error is a bad input error
    ///
    /// This includes BadInput and its subtypes:
    /// - NotFound
    /// - UnknownDataSource
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::error::SzError;
    ///
    /// let error = SzError::not_found("Entity not found");
    /// assert!(error.is_bad_input());
    /// ```
    pub fn is_bad_input(&self) -> bool {
        matches!(
            self,
            SzError::BadInput(_) | SzError::NotFound(_) | SzError::UnknownDataSource(_)
        )
    }

    /// Returns true if this is a database-related error
    ///
    /// This includes ALL database errors regardless of retryability:
    /// - Database (unrecoverable)
    /// - DatabaseConnectionLost (retryable)
    /// - DatabaseTransient (retryable)
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::error::SzError;
    ///
    /// // Unrecoverable database error
    /// let error = SzError::database("Schema error");
    /// assert!(error.is_database());
    /// assert!(error.is_unrecoverable());
    ///
    /// // Retryable database error
    /// let error = SzError::database_transient("Deadlock");
    /// assert!(error.is_database());
    /// assert!(error.is_retryable());
    /// ```
    pub fn is_database(&self) -> bool {
        matches!(
            self,
            SzError::Database(_)
                | SzError::DatabaseConnectionLost(_)
                | SzError::DatabaseTransient(_)
        )
    }

    /// Returns true if this is a license-related error
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::error::SzError;
    ///
    /// let error = SzError::license("License expired");
    /// assert!(error.is_license());
    /// ```
    pub fn is_license(&self) -> bool {
        matches!(self, SzError::License(_))
    }

    /// Returns true if this is a configuration-related error
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::error::SzError;
    ///
    /// let error = SzError::configuration("Invalid config");
    /// assert!(error.is_configuration());
    /// ```
    pub fn is_configuration(&self) -> bool {
        matches!(self, SzError::Configuration(_))
    }

    /// Returns true if this is an initialization-related error
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::error::SzError;
    ///
    /// let error = SzError::not_initialized("SDK not initialized");
    /// assert!(error.is_initialization());
    /// ```
    pub fn is_initialization(&self) -> bool {
        matches!(self, SzError::NotInitialized(_))
    }

    /// Returns this error's type hierarchy from most specific to least
    ///
    /// This makes parent-child relationships explicit and queryable at runtime.
    /// The first element is always the most specific type, followed by parent
    /// categories in order.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::error::{SzError, ErrorCategory};
    ///
    /// let err = SzError::database_transient("Deadlock");
    ///
    /// // Get the full hierarchy
    /// let hierarchy = err.hierarchy();
    /// assert_eq!(hierarchy, vec![
    ///     ErrorCategory::DatabaseTransient,
    ///     ErrorCategory::Retryable,
    /// ]);
    ///
    /// // Check if error "is a" Retryable (polymorphic check)
    /// assert!(err.is(ErrorCategory::Retryable));
    /// assert!(err.is(ErrorCategory::DatabaseTransient));
    /// ```
    pub fn hierarchy(&self) -> Vec<ErrorCategory> {
        // If we have an error code, use the generated hierarchy
        if let Some(code) = self.error_code() {
            let generated = crate::error_category_bridge::get_error_hierarchy(code);
            if !generated.is_empty() {
                return generated;
            }
        }

        // Fallback to manual mapping for errors without codes
        match self {
            // BadInput family
            Self::BadInput(_) => vec![ErrorCategory::BadInput],
            Self::NotFound(_) => vec![ErrorCategory::NotFound, ErrorCategory::BadInput],
            Self::UnknownDataSource(_) => {
                vec![ErrorCategory::UnknownDataSource, ErrorCategory::BadInput]
            }

            // Retryable family
            Self::Retryable(_) => vec![ErrorCategory::Retryable],
            Self::DatabaseConnectionLost(_) => {
                vec![
                    ErrorCategory::DatabaseConnectionLost,
                    ErrorCategory::Retryable,
                ]
            }
            Self::DatabaseTransient(_) => {
                vec![ErrorCategory::DatabaseTransient, ErrorCategory::Retryable]
            }
            Self::RetryTimeoutExceeded(_) => {
                vec![
                    ErrorCategory::RetryTimeoutExceeded,
                    ErrorCategory::Retryable,
                ]
            }

            // Unrecoverable family
            Self::Unrecoverable(_) => vec![ErrorCategory::Unrecoverable],
            Self::Database(_) => vec![ErrorCategory::Database, ErrorCategory::Unrecoverable],
            Self::License(_) => vec![ErrorCategory::License, ErrorCategory::Unrecoverable],
            Self::NotInitialized(_) => {
                vec![ErrorCategory::NotInitialized, ErrorCategory::Unrecoverable]
            }
            Self::Unhandled(_) => vec![ErrorCategory::Unhandled, ErrorCategory::Unrecoverable],

            // Standalone types
            Self::Configuration(_) => vec![ErrorCategory::Configuration],
            Self::ReplaceConflict(_) => vec![ErrorCategory::ReplaceConflict],
            Self::EnvironmentDestroyed(_) => vec![ErrorCategory::EnvironmentDestroyed],
            Self::SessionClosed(_) => vec![ErrorCategory::SessionClosed],
            Self::SessionCapReached(_) => vec![ErrorCategory::SessionCapReached],
            Self::SessionFaulted(_) => vec![ErrorCategory::SessionFaulted],
            Self::CloseInCall(_) => vec![ErrorCategory::CloseInCall],
            Self::Unknown(_) => vec![ErrorCategory::Unknown],

            // FFI errors (no hierarchy)
            Self::Ffi(_) | Self::Json(_) | Self::StringConversion(_) => vec![],
        }
    }

    /// Checks if this error belongs to a category (polymorphic check)
    ///
    /// This checks the entire hierarchy, so `DatabaseTransient` will return
    /// true for both `ErrorCategory::DatabaseTransient` and `ErrorCategory::Retryable`.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::error::{SzError, ErrorCategory};
    ///
    /// let err = SzError::database_transient("Deadlock");
    ///
    /// // Check specific type
    /// assert!(err.is(ErrorCategory::DatabaseTransient));
    ///
    /// // Check parent category (polymorphic)
    /// assert!(err.is(ErrorCategory::Retryable));
    ///
    /// // Not in this category
    /// assert!(!err.is(ErrorCategory::BadInput));
    /// ```
    pub fn is(&self, category: ErrorCategory) -> bool {
        self.hierarchy().contains(&category)
    }

    // ========================================================================
    // Error Metadata - For Error Reporting Integration
    // ========================================================================

    /// Returns the error category as a string.
    ///
    /// Useful for structured logging, metrics, and error reporting systems
    /// that categorize errors by type.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::prelude::*;
    ///
    /// # fn example(engine: &dyn SzEngine) {
    /// if let Err(e) = engine.add_record("TEST", "1", "{}", None) {
    ///     eprintln!("[{}] {}", e.category(), e);
    ///     // e.g. "[bad_input] Bad input: ..."
    /// }
    /// # }
    pub fn category(&self) -> &'static str {
        match self {
            Self::BadInput(_) | Self::NotFound(_) | Self::UnknownDataSource(_) => "bad_input",
            Self::Configuration(_) => "configuration",
            Self::Database(_) => "database",
            Self::DatabaseConnectionLost(_) => "database_connection",
            Self::DatabaseTransient(_) => "database_transient",
            Self::License(_) => "license",
            Self::NotInitialized(_) => "not_initialized",
            Self::Retryable(_) | Self::RetryTimeoutExceeded(_) => "retryable",
            Self::Unrecoverable(_) | Self::Unhandled(_) => "unrecoverable",
            Self::ReplaceConflict(_) => "replace_conflict",
            Self::EnvironmentDestroyed(_) => "environment_destroyed",
            Self::SessionClosed(_) => "session_closed",
            Self::SessionCapReached(_) => "session_cap_reached",
            Self::SessionFaulted(_) => "session_faulted",
            Self::CloseInCall(_) => "close_in_call",
            Self::Unknown(_) => "unknown",
            Self::Ffi(_) => "ffi",
            Self::Json(_) => "json",
            Self::StringConversion(_) => "string_conversion",
        }
    }

    /// Returns the severity level of this error.
    ///
    /// Severity levels:
    /// - `"critical"`: License failures, unhandled errors
    /// - `"high"`: Database errors, not initialized
    /// - `"medium"`: Connection issues, transient errors, configuration
    /// - `"low"`: Input validation, not found
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::prelude::*;
    ///
    /// # fn example(engine: &dyn SzEngine) {
    /// if let Err(e) = engine.add_record("TEST", "1", "{}", None) {
    ///     eprintln!("[{}:{}] {}", e.severity(), e.category(), e);
    /// }
    /// # }
    pub fn severity(&self) -> &'static str {
        match self {
            Self::License(_) | Self::Unrecoverable(_) | Self::Unhandled(_) => "critical",
            Self::Database(_) | Self::NotInitialized(_) | Self::SessionFaulted(_) => "high",
            Self::DatabaseConnectionLost(_)
            | Self::DatabaseTransient(_)
            | Self::Configuration(_) => "medium",
            _ => "low",
        }
    }

    // ========================================================================
    // Error Code Mapping - From Native Senzing Errors
    // ========================================================================

    /// Creates an error from getLastExceptionCode() with message from getLastException()
    ///
    /// This method maps native Senzing error codes to the appropriate Rust error type.
    /// The mapping is auto-generated from szerrors.json and covers every Senzing error code in it.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::error::{SzError, SzComponent};
    ///
    /// let error = SzError::from_code_with_message(999, SzComponent::Engine);
    /// assert!(matches!(error, SzError::License(_)));
    /// assert_eq!(error.error_code(), Some(999));
    /// ```
    pub fn from_code_with_message(error_code: i64, component: SzComponent) -> Self {
        let error_msg = Self::get_last_exception_message(component, error_code);
        let ctx = ErrorContext::with_code(error_msg, error_code, component);

        // libSz names the code's category; it maps to the variant of that name or its nearest ancestor's
        crate::error_category_bridge::map_error_code(error_code, ctx)
    }

    /// The text of this thread's last exception. v5 reports every failure, whatever the
    /// component, through ONE thread-local last exception (`SzEnvironment_getLastException`).
    fn get_last_exception_message(_component: SzComponent, error_code: i64) -> String {
        use libc::c_char;

        const BUFFER_SIZE: usize = 4096;
        let mut buffer = vec![0 as c_char; BUFFER_SIZE];
        // SAFETY: the buffer is writable for BUFFER_SIZE bytes; native NUL-terminates.
        let copied =
            unsafe { crate::ffi::SzEnvironment_getLastException(buffer.as_mut_ptr(), BUFFER_SIZE) };
        if copied > 0 {
            // SAFETY: native wrote a NUL-terminated string into the buffer.
            if let Ok(message) = unsafe { CStr::from_ptr(buffer.as_ptr()) }.to_str()
                && !message.is_empty()
            {
                return message.to_string();
            }
        }
        format!("Native error (code: {error_code})")
    }

    /// Creates an error from getLastExceptionCode() (legacy method for compatibility)
    pub fn from_code(error_code: i64) -> Self {
        // Default to Engine component for backward compatibility
        Self::from_code_with_message(error_code, SzComponent::Engine)
    }

    /// Creates an Unknown error from a source error
    pub fn from_source(source: Box<dyn std::error::Error + Send + Sync>) -> Self {
        let message = source.to_string();
        Self::Unknown(ErrorContext {
            message,
            code: None,
            component: None,
            source: Some(source),
        })
    }

    /// Creates an Unknown error with a custom message and source
    pub fn with_message_and_source<S: Into<String>>(
        message: S,
        source: Box<dyn std::error::Error + Send + Sync>,
    ) -> Self {
        Self::Unknown(ErrorContext {
            message: message.into(),
            code: None,
            component: None,
            source: Some(source),
        })
    }
}

// ========================================================================
// ErrorContext Extension Methods
// ========================================================================

impl ErrorContext {
    /// Adds a source error (builder pattern)
    ///
    /// This is useful for chaining error construction:
    ///
    /// ```no_run
    /// use sz_rust_sdk::error::ErrorContext;
    ///
    /// let ctx = ErrorContext::new("Parse failed")
    ///     .with_source(std::io::Error::other("IO error"));
    /// ```
    pub fn chain_source<E>(mut self, source: E) -> Self
    where
        E: std::error::Error + Send + Sync + 'static,
    {
        self.source = Some(Box::new(source));
        self
    }
}

// ========================================================================
// SzError Extension Methods for Builder Pattern
// ========================================================================

impl SzError {
    /// Adds a source error to this error (builder pattern)
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::error::SzError;
    ///
    /// fn parse_config(data: &str) -> Result<(), SzError> {
    ///     let json_result: Result<serde_json::Value, _> = serde_json::from_str(data);
    ///     json_result.map_err(|e|
    ///         SzError::configuration("Invalid JSON config")
    ///             .with_source(e)
    ///     )?;
    ///     Ok(())
    /// }
    /// ```
    pub fn with_source<E>(mut self, source: E) -> Self
    where
        E: std::error::Error + Send + Sync + 'static,
    {
        match &mut self {
            Self::BadInput(ctx)
            | Self::Configuration(ctx)
            | Self::Database(ctx)
            | Self::License(ctx)
            | Self::NotFound(ctx)
            | Self::Retryable(ctx)
            | Self::Unrecoverable(ctx)
            | Self::Unknown(ctx)
            | Self::NotInitialized(ctx)
            | Self::DatabaseConnectionLost(ctx)
            | Self::DatabaseTransient(ctx)
            | Self::ReplaceConflict(ctx)
            | Self::RetryTimeoutExceeded(ctx)
            | Self::Unhandled(ctx)
            | Self::UnknownDataSource(ctx)
            | Self::EnvironmentDestroyed(ctx)
            | Self::SessionClosed(ctx)
            | Self::SessionCapReached(ctx)
            | Self::SessionFaulted(ctx)
            | Self::CloseInCall(ctx)
            | Self::Ffi(ctx) => {
                ctx.source = Some(Box::new(source));
            }
            // Json and StringConversion already have their source
            Self::Json(_) | Self::StringConversion(_) => {}
        }
        self
    }
}

// ========================================================================
// Tests
// ========================================================================

#[cfg(test)]
mod test_error_mapping {
    use super::*;
    use std::error::Error;

    #[test]
    fn test_error_code_10_maps_to_retry_timeout() {
        let error = SzError::from_code(10);
        assert!(
            matches!(error, SzError::RetryTimeoutExceeded(_)),
            "Error code 10 should map to RetryTimeoutExceeded, got: {error:?}"
        );
        // Regression guard for issue #26: RetryTimeoutExceeded must be
        // produced from a native code AND classify as retryable, so consumer
        // `matches!(err, SzError::RetryTimeoutExceeded { .. })` / retry loops
        // are not dead code.
        assert!(
            error.is_retryable(),
            "RetryTimeoutExceeded must be retryable"
        );
        assert!(error.is(ErrorCategory::Retryable));
        assert_eq!(error.error_code(), Some(10));
    }

    #[test]
    fn test_error_code_87_maps_to_unhandled() {
        let error = SzError::from_code(87);
        assert!(
            matches!(error, SzError::Unhandled(_)),
            "Error code 87 should map to Unhandled, got: {error:?}"
        );
        assert_eq!(error.error_code(), Some(87));
    }

    #[test]
    fn test_error_code_1006_maps_to_connection_lost() {
        let error = SzError::from_code(1006);
        assert!(
            matches!(error, SzError::DatabaseConnectionLost(_)),
            "Error code 1006 should map to DatabaseConnectionLost, got: {error:?}"
        );
        assert!(error.is_retryable());
        assert_eq!(error.error_code(), Some(1006));
    }

    /// Classifications that changed with the Senzing 4.5.0 szerrors.json.
    #[test]
    fn test_szerrors_4_5_0_classifications() {
        for code in [38, 39] {
            let error = SzError::from_code(code);
            assert!(
                matches!(error, SzError::NotFound(_)),
                "code {code} is SzNotFoundError in 4.5.0, got: {error:?}"
            );
            assert!(error.is_bad_input(), "NotFound extends BadInput: {error:?}");
        }
        let error = SzError::from_code(1020);
        assert!(
            matches!(error, SzError::DatabaseConnectionLost(_)),
            "code 1020 is SzDatabaseConnectionLostError, got: {error:?}"
        );
        assert!(error.is_retryable());
        for code in [1021, 1022] {
            let error = SzError::from_code(code);
            assert!(
                matches!(error, SzError::Database(_)),
                "code {code}: {error:?}"
            );
        }
        for code in [2295, 2296, 7248, 9221] {
            let error = SzError::from_code(code);
            assert!(
                matches!(error, SzError::Configuration(_)),
                "code {code}: {error:?}"
            );
        }
        // 7211 was removed from szerrors.json, so it falls back to the base category.
        let error = SzError::from_code(7211);
        assert!(matches!(error, SzError::Unknown(_)), "code 7211: {error:?}");
    }

    #[test]
    fn test_error_code_1007_maps_to_connection_lost() {
        let error = SzError::from_code(1007);
        assert!(
            matches!(error, SzError::DatabaseConnectionLost(_)),
            "Error code 1007 should map to DatabaseConnectionLost, got: {error:?}"
        );
        assert!(error.is_retryable());
    }

    #[test]
    fn test_error_code_1008_maps_to_database_transient() {
        let error = SzError::from_code(1008);
        assert!(
            matches!(error, SzError::DatabaseTransient(_)),
            "Error code 1008 should map to DatabaseTransient, got: {error:?}"
        );
        assert!(error.is_retryable());
        assert_eq!(error.error_code(), Some(1008));
    }

    #[test]
    fn test_not_initialized_error_codes() {
        for code in [48, 49, 50, 53] {
            let error = SzError::from_code(code);
            assert!(
                matches!(error, SzError::NotInitialized(_)),
                "Error code {code} should map to NotInitialized, got: {error:?}"
            );
        }
    }

    #[test]
    fn test_license_error_code_999() {
        let error = SzError::from_code(999);
        assert!(
            matches!(error, SzError::License(_)),
            "Error code 999 should map to License, got: {error:?}"
        );
        assert_eq!(error.error_code(), Some(999));
    }

    #[test]
    fn test_database_error_range() {
        let error = SzError::from_code(1010);
        assert!(
            matches!(error, SzError::Database(_)),
            "Error code 1010 should map to Database, got: {error:?}"
        );
    }

    #[test]
    fn test_bad_input_range() {
        // Test codes that map to BadInput (excluding NotFound/UnknownDataSource subtypes)
        for code in [2, 7, 22, 51, 88] {
            let error = SzError::from_code(code);
            assert!(
                matches!(error, SzError::BadInput(_)),
                "Error code {code} should map to BadInput, got: {error:?}"
            );
        }

        // Code 33 is NotFound (subtype of BadInput)
        let error = SzError::from_code(33);
        assert!(
            matches!(error, SzError::NotFound(_)),
            "Error code 33 should map to NotFound, got: {error:?}"
        );
        // But it should still be recognized as BadInput category
        assert!(error.is_bad_input());
    }

    #[test]
    fn test_configuration_range() {
        let error = SzError::from_code(2001);
        assert!(
            matches!(error, SzError::Configuration(_)),
            "Error code 2001 should map to Configuration, got: {error:?}"
        );
    }

    #[test]
    fn test_unknown_error_default() {
        let error = SzError::from_code(99999);
        assert!(
            matches!(error, SzError::Unknown(_)),
            "Error code 99999 should map to Unknown, got: {error:?}"
        );
    }

    #[test]
    fn test_from_code_with_message() {
        let error = SzError::from_code_with_message(999, SzComponent::Config);
        assert!(matches!(error, SzError::License(_)));
        assert_eq!(error.component(), Some(SzComponent::Config));
        assert_eq!(error.error_code(), Some(999));
    }

    #[test]
    fn test_error_with_source() {
        let json_err = serde_json::from_str::<serde_json::Value>("invalid").unwrap_err();
        let error = SzError::configuration("Parse failed").with_source(json_err);

        assert!(matches!(error, SzError::Configuration(_)));
        assert!(error.source().is_some());
    }

    #[test]
    fn test_is_retryable_methods() {
        assert!(SzError::retry_timeout_exceeded("Timeout").is_retryable());
        assert!(SzError::database_connection_lost("Lost").is_retryable());
        assert!(SzError::database_transient("Deadlock").is_retryable());
        assert!(!SzError::bad_input("Invalid").is_retryable());
    }

    #[test]
    fn test_is_unrecoverable_methods() {
        assert!(SzError::license("Expired").is_unrecoverable());
        assert!(SzError::not_initialized("Not init").is_unrecoverable());
        assert!(SzError::database("DB error").is_unrecoverable());
        assert!(!SzError::bad_input("Invalid").is_unrecoverable());
    }

    #[test]
    fn test_is_bad_input_methods() {
        assert!(SzError::bad_input("Invalid").is_bad_input());
        assert!(SzError::not_found("Missing").is_bad_input());
        assert!(SzError::unknown_data_source("Unknown").is_bad_input());
        assert!(!SzError::configuration("Config").is_bad_input());
    }

    #[test]
    fn test_error_context_preservation() {
        let error = SzError::from_code_with_message(1008, SzComponent::Engine);

        assert_eq!(error.error_code(), Some(1008));
        assert_eq!(error.component(), Some(SzComponent::Engine));
        assert!(error.is_retryable());
    }

    #[test]
    fn test_error_category() {
        assert_eq!(
            SzError::database_transient("test").category(),
            "database_transient"
        );
        assert_eq!(SzError::license("test").category(), "license");
        assert_eq!(SzError::bad_input("test").category(), "bad_input");
        assert_eq!(SzError::not_found("test").category(), "bad_input");
        assert_eq!(SzError::configuration("test").category(), "configuration");
    }

    #[test]
    fn test_error_severity() {
        assert_eq!(SzError::license("test").severity(), "critical");
        assert_eq!(SzError::unhandled("test").severity(), "critical");
        assert_eq!(SzError::database("test").severity(), "high");
        assert_eq!(SzError::database_transient("test").severity(), "medium");
        assert_eq!(SzError::bad_input("test").severity(), "low");
    }

    #[test]
    fn test_error_metadata_complete() {
        let error = SzError::from_code_with_message(1008, SzComponent::Engine);

        // Verify all metadata is accessible
        assert_eq!(error.error_code(), Some(1008));
        assert_eq!(error.component(), Some(SzComponent::Engine));
        assert_eq!(error.category(), "database_transient");
        assert_eq!(error.severity(), "medium");
        assert!(error.is_retryable());
        assert!(!error.is_unrecoverable());
        assert!(!error.is_bad_input());
    }

    #[test]
    fn test_result_ext_or_retry() {
        use super::SzResultExt;

        // Retryable error should trigger retry
        let result: SzResult<i32> = Err(SzError::database_transient("Deadlock"));
        let retried = result.or_retry(|e| {
            assert!(e.is_retryable());
            Ok(42)
        });
        assert_eq!(retried.unwrap(), 42);

        // Non-retryable error should propagate
        let result: SzResult<i32> = Err(SzError::license("Expired"));
        let retried = result.or_retry(|_| Ok(42));
        assert!(retried.is_err());
        assert!(retried.unwrap_err().is_unrecoverable());
    }

    #[test]
    fn test_result_ext_filter_retryable() {
        use super::SzResultExt;

        // Success should return Some
        let result: SzResult<i32> = Ok(42);
        assert_eq!(result.filter_retryable().unwrap(), Some(42));

        // Retryable error should return None
        let result: SzResult<i32> = Err(SzError::database_transient("Deadlock"));
        assert_eq!(result.filter_retryable().unwrap(), None);

        // Non-retryable error should propagate
        let result: SzResult<i32> = Err(SzError::license("Expired"));
        assert!(result.filter_retryable().is_err());
    }

    #[test]
    fn test_result_ext_is_retryable_error() {
        use super::SzResultExt;

        let ok_result: SzResult<i32> = Ok(42);
        assert!(!ok_result.is_retryable_error());

        let retryable: SzResult<i32> = Err(SzError::database_transient("Deadlock"));
        assert!(retryable.is_retryable_error());

        let not_retryable: SzResult<i32> = Err(SzError::license("Expired"));
        assert!(!not_retryable.is_retryable_error());
    }

    #[test]
    fn test_result_ext_is_unrecoverable_error() {
        use super::SzResultExt;

        let ok_result: SzResult<i32> = Ok(42);
        assert!(!ok_result.is_unrecoverable_error());

        let unrecoverable: SzResult<i32> = Err(SzError::license("Expired"));
        assert!(unrecoverable.is_unrecoverable_error());

        let recoverable: SzResult<i32> = Err(SzError::bad_input("Invalid"));
        assert!(!recoverable.is_unrecoverable_error());
    }

    #[test]
    fn test_result_ext_is_bad_input_error() {
        use super::SzResultExt;

        let ok_result: SzResult<i32> = Ok(42);
        assert!(!ok_result.is_bad_input_error());

        let bad_input: SzResult<i32> = Err(SzError::bad_input("Invalid"));
        assert!(bad_input.is_bad_input_error());

        let not_bad_input: SzResult<i32> = Err(SzError::license("Expired"));
        assert!(!not_bad_input.is_bad_input_error());
    }

    #[test]
    fn test_is_database_methods() {
        // All database-related errors
        assert!(SzError::database("Schema error").is_database());
        assert!(SzError::database_connection_lost("Lost").is_database());
        assert!(SzError::database_transient("Deadlock").is_database());

        // Non-database errors
        assert!(!SzError::license("Expired").is_database());
        assert!(!SzError::configuration("Invalid").is_database());

        // Database errors can be retryable or unrecoverable
        assert!(SzError::database("Schema").is_database());
        assert!(SzError::database("Schema").is_unrecoverable());

        assert!(SzError::database_transient("Deadlock").is_database());
        assert!(SzError::database_transient("Deadlock").is_retryable());
    }

    #[test]
    fn test_is_license_methods() {
        assert!(SzError::license("Expired").is_license());
        assert!(!SzError::database("Error").is_license());
    }

    #[test]
    fn test_is_configuration_methods() {
        assert!(SzError::configuration("Invalid").is_configuration());
        assert!(!SzError::database("Error").is_configuration());
    }

    #[test]
    fn test_is_initialization_methods() {
        assert!(SzError::not_initialized("Not init").is_initialization());
        assert!(!SzError::database("Error").is_initialization());
    }

    #[test]
    fn test_error_domain_and_behavior_combined() {
        // Database error that's retryable
        let error = SzError::database_transient("Deadlock");
        assert!(error.is_database());
        assert!(error.is_retryable());
        assert!(!error.is_unrecoverable());

        // Database error that's unrecoverable
        let error = SzError::database("Schema error");
        assert!(error.is_database());
        assert!(error.is_unrecoverable());
        assert!(!error.is_retryable());
    }

    // ========================================================================
    // Error Hierarchy Tests
    // ========================================================================

    #[test]
    fn test_hierarchy_database_transient() {
        let err = SzError::database_transient("Deadlock");
        let hierarchy = err.hierarchy();

        assert_eq!(hierarchy.len(), 2);
        assert_eq!(hierarchy[0], ErrorCategory::DatabaseTransient);
        assert_eq!(hierarchy[1], ErrorCategory::Retryable);
    }

    #[test]
    fn test_hierarchy_not_found() {
        let err = SzError::not_found("Entity 123");
        let hierarchy = err.hierarchy();

        assert_eq!(hierarchy.len(), 2);
        assert_eq!(hierarchy[0], ErrorCategory::NotFound);
        assert_eq!(hierarchy[1], ErrorCategory::BadInput);
    }

    #[test]
    fn test_hierarchy_database() {
        let err = SzError::database("Schema error");
        let hierarchy = err.hierarchy();

        assert_eq!(hierarchy.len(), 2);
        assert_eq!(hierarchy[0], ErrorCategory::Database);
        assert_eq!(hierarchy[1], ErrorCategory::Unrecoverable);
    }

    #[test]
    fn test_hierarchy_license() {
        let err = SzError::license("License expired");
        let hierarchy = err.hierarchy();

        assert_eq!(hierarchy.len(), 2);
        assert_eq!(hierarchy[0], ErrorCategory::License);
        assert_eq!(hierarchy[1], ErrorCategory::Unrecoverable);
    }

    #[test]
    fn test_hierarchy_configuration() {
        let err = SzError::configuration("Invalid config");
        let hierarchy = err.hierarchy();

        assert_eq!(hierarchy.len(), 1);
        assert_eq!(hierarchy[0], ErrorCategory::Configuration);
    }

    #[test]
    fn test_is_method_specific_type() {
        let err = SzError::database_transient("Deadlock");

        // Should match specific type
        assert!(err.is(ErrorCategory::DatabaseTransient));
    }

    #[test]
    fn test_is_method_parent_type() {
        let err = SzError::database_transient("Deadlock");

        // Should match parent type (polymorphic)
        assert!(err.is(ErrorCategory::Retryable));
    }

    #[test]
    fn test_is_method_negative() {
        let err = SzError::database_transient("Deadlock");

        // Should NOT match unrelated types
        assert!(!err.is(ErrorCategory::BadInput));
        assert!(!err.is(ErrorCategory::Unrecoverable));
        assert!(!err.is(ErrorCategory::Configuration));
    }

    #[test]
    fn test_is_method_all_retryable_subtypes() {
        // All Retryable subtypes should match Retryable category
        assert!(SzError::database_connection_lost("Lost").is(ErrorCategory::Retryable));
        assert!(SzError::database_transient("Deadlock").is(ErrorCategory::Retryable));
        assert!(SzError::retry_timeout_exceeded("Timeout").is(ErrorCategory::Retryable));
    }

    #[test]
    fn test_is_method_all_unrecoverable_subtypes() {
        // All Unrecoverable subtypes should match Unrecoverable category
        assert!(SzError::database("DB error").is(ErrorCategory::Unrecoverable));
        assert!(SzError::license("Expired").is(ErrorCategory::Unrecoverable));
        assert!(SzError::not_initialized("Not init").is(ErrorCategory::Unrecoverable));
        assert!(SzError::unhandled("Unhandled").is(ErrorCategory::Unrecoverable));
    }

    #[test]
    fn test_is_method_all_bad_input_subtypes() {
        // All BadInput subtypes should match BadInput category
        assert!(SzError::not_found("Missing").is(ErrorCategory::BadInput));
        assert!(SzError::unknown_data_source("Unknown").is(ErrorCategory::BadInput));
        assert!(SzError::bad_input("Invalid").is(ErrorCategory::BadInput));
    }

    // ========================================================================
    // Generated Error Code Mapping Tests
    // ========================================================================

    #[test]
    fn test_generated_mapping_sample_codes() {
        // Test a sample of error codes from different ranges to verify generated mappings

        // BadInput range
        let err = SzError::from_code(2);
        assert!(matches!(err, SzError::BadInput(_)));

        let err = SzError::from_code(7);
        assert!(matches!(err, SzError::BadInput(_)));

        // RetryTimeoutExceeded (specific code 10)
        let err = SzError::from_code(10);
        assert!(matches!(err, SzError::RetryTimeoutExceeded(_)));

        // Configuration range
        let err = SzError::from_code(14);
        assert!(matches!(err, SzError::Configuration(_)));

        // NotInitialized (specific codes)
        let err = SzError::from_code(48);
        assert!(matches!(err, SzError::NotInitialized(_)));

        // Unhandled (specific code 87)
        let err = SzError::from_code(87);
        assert!(matches!(err, SzError::Unhandled(_)));

        // License (specific code 999)
        let err = SzError::from_code(999);
        assert!(matches!(err, SzError::License(_)));

        // DatabaseConnectionLost (specific codes)
        let err = SzError::from_code(1006);
        assert!(matches!(err, SzError::DatabaseConnectionLost(_)));

        let err = SzError::from_code(1007);
        assert!(matches!(err, SzError::DatabaseConnectionLost(_)));

        // DatabaseTransient (specific code 1008)
        let err = SzError::from_code(1008);
        assert!(matches!(err, SzError::DatabaseTransient(_)));

        // Database (other codes in range)
        let err = SzError::from_code(1010);
        assert!(matches!(err, SzError::Database(_)));

        // Configuration (2000-2300 range)
        let err = SzError::from_code(2001);
        assert!(matches!(err, SzError::Configuration(_)));
    }

    #[test]
    fn test_generated_mapping_with_hierarchy() {
        // Test that generated mappings provide correct hierarchy
        let err = SzError::from_code(1008); // DatabaseTransient

        // Verify error code is preserved
        assert_eq!(err.error_code(), Some(1008));

        // Verify hierarchy is correct
        assert!(err.is(ErrorCategory::DatabaseTransient));
        assert!(err.is(ErrorCategory::Retryable));

        // Verify it's recognized as retryable
        assert!(err.is_retryable());
    }

    #[test]
    fn test_all_specific_error_codes() {
        // Test all the specific error codes that have special handling
        let test_cases = vec![
            (
                10,
                ErrorCategory::RetryTimeoutExceeded,
                ErrorCategory::Retryable,
            ),
            (87, ErrorCategory::Unhandled, ErrorCategory::Unrecoverable),
            (
                48,
                ErrorCategory::NotInitialized,
                ErrorCategory::Unrecoverable,
            ),
            (
                49,
                ErrorCategory::NotInitialized,
                ErrorCategory::Unrecoverable,
            ),
            (
                50,
                ErrorCategory::NotInitialized,
                ErrorCategory::Unrecoverable,
            ),
            (
                53,
                ErrorCategory::NotInitialized,
                ErrorCategory::Unrecoverable,
            ),
            (999, ErrorCategory::License, ErrorCategory::Unrecoverable),
            (
                1006,
                ErrorCategory::DatabaseConnectionLost,
                ErrorCategory::Retryable,
            ),
            (
                1007,
                ErrorCategory::DatabaseConnectionLost,
                ErrorCategory::Retryable,
            ),
            (
                1008,
                ErrorCategory::DatabaseTransient,
                ErrorCategory::Retryable,
            ),
        ];

        for (code, specific, parent) in test_cases {
            let err = SzError::from_code(code);
            assert!(
                err.is(specific),
                "Error code {} should be {:?}",
                code,
                specific
            );
            assert!(
                err.is(parent),
                "Error code {} should also be {:?} (parent)",
                code,
                parent
            );
        }
    }

    #[test]
    fn test_error_code_preservation() {
        // Verify that error codes are preserved through the mapping process
        for code in [2, 10, 48, 87, 999, 1006, 1008, 2001] {
            let err = SzError::from_code(code);
            assert_eq!(
                err.error_code(),
                Some(code),
                "Error code {} should be preserved",
                code
            );
        }
    }
}

#[cfg(test)]
mod test_sz_error_inspect {
    use super::*;

    // A custom wrapper error to test chain walking
    #[derive(Debug)]
    struct AppError {
        source: Box<dyn std::error::Error + Send + Sync>,
    }

    impl std::fmt::Display for AppError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "app error")
        }
    }

    impl std::error::Error for AppError {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            Some(&*self.source)
        }
    }

    #[test]
    fn test_find_in_chain_direct_sz_error() {
        let err = SzError::database_transient("Deadlock");
        let found = SzError::find_in_chain(&err);
        assert!(found.is_some());
        assert!(found.unwrap().is_retryable());
    }

    #[test]
    fn test_find_in_chain_no_sz_error() {
        let err = std::io::Error::new(std::io::ErrorKind::NotFound, "missing");
        assert!(SzError::find_in_chain(&err).is_none());
    }

    #[test]
    fn test_find_in_chain_wrapped_sz_error() {
        let sz = SzError::license("Expired");
        let wrapper = AppError {
            source: Box::new(sz),
        };
        let found = SzError::find_in_chain(&wrapper);
        assert!(found.is_some());
        assert!(found.unwrap().is_license());
    }

    #[test]
    fn test_find_in_chain_double_wrapped() {
        let sz = SzError::not_found("Entity 42");
        let inner = AppError {
            source: Box::new(sz),
        };
        let outer = AppError {
            source: Box::new(inner),
        };
        let found = SzError::find_in_chain(&outer);
        assert!(found.is_some());
        assert!(found.unwrap().is_bad_input());
    }

    #[test]
    fn test_inspect_trait_on_sz_error() {
        let err = SzError::database_connection_lost("Connection reset");
        assert!(err.is_sz_retryable());
        assert!(!err.is_sz_unrecoverable());
        assert!(!err.is_sz_bad_input());
        assert!(err.is_sz(ErrorCategory::Retryable));
        assert!(err.is_sz(ErrorCategory::DatabaseConnectionLost));
        assert!(!err.is_sz(ErrorCategory::BadInput));
    }

    #[test]
    fn test_inspect_trait_on_non_sz_error() {
        let err = std::io::Error::new(std::io::ErrorKind::BrokenPipe, "pipe broke");
        assert!(!err.is_sz_retryable());
        assert!(!err.is_sz_unrecoverable());
        assert!(!err.is_sz_bad_input());
        assert!(!err.is_sz(ErrorCategory::Retryable));
        assert!(err.sz_error().is_none());
    }

    #[test]
    fn test_inspect_trait_on_wrapped_error() {
        let sz = SzError::database_transient("Deadlock");
        let wrapper = AppError {
            source: Box::new(sz),
        };
        assert!(wrapper.is_sz_retryable());
        assert!(!wrapper.is_sz_unrecoverable());
        assert!(wrapper.is_sz(ErrorCategory::DatabaseTransient));
        assert!(wrapper.is_sz(ErrorCategory::Retryable));
    }

    #[test]
    fn test_inspect_trait_on_box_dyn_error() {
        let sz = SzError::not_initialized("SDK not initialized");
        let boxed: Box<dyn std::error::Error> = Box::new(sz);
        assert!(boxed.is_sz_unrecoverable());
        assert!(!boxed.is_sz_retryable());
        assert!(boxed.is_sz(ErrorCategory::NotInitialized));
        assert!(boxed.is_sz(ErrorCategory::Unrecoverable));
    }

    #[test]
    fn test_inspect_trait_on_box_dyn_error_send_sync() {
        let sz = SzError::unknown_data_source("FAKE_SOURCE");
        let boxed: Box<dyn std::error::Error + Send + Sync> = Box::new(sz);
        assert!(boxed.is_sz_bad_input());
        assert!(boxed.is_sz(ErrorCategory::UnknownDataSource));
        assert!(boxed.is_sz(ErrorCategory::BadInput));
    }

    #[test]
    fn test_inspect_sz_error_returns_reference() {
        let sz = SzError::configuration("Bad config");
        let wrapper = AppError {
            source: Box::new(sz),
        };
        let found = wrapper.sz_error().unwrap();
        assert!(found.is_configuration());
        assert_eq!(found.message(), "Bad config");
    }

    #[test]
    fn test_inspect_all_categories() {
        // Verify every category is reachable through the trait
        let cases: Vec<(SzError, ErrorCategory)> = vec![
            (SzError::bad_input("x"), ErrorCategory::BadInput),
            (SzError::not_found("x"), ErrorCategory::NotFound),
            (
                SzError::unknown_data_source("x"),
                ErrorCategory::UnknownDataSource,
            ),
            (SzError::retryable("x"), ErrorCategory::Retryable),
            (
                SzError::database_connection_lost("x"),
                ErrorCategory::DatabaseConnectionLost,
            ),
            (
                SzError::database_transient("x"),
                ErrorCategory::DatabaseTransient,
            ),
            (
                SzError::retry_timeout_exceeded("x"),
                ErrorCategory::RetryTimeoutExceeded,
            ),
            (SzError::unrecoverable("x"), ErrorCategory::Unrecoverable),
            (SzError::database("x"), ErrorCategory::Database),
            (SzError::license("x"), ErrorCategory::License),
            (SzError::not_initialized("x"), ErrorCategory::NotInitialized),
            (SzError::unhandled("x"), ErrorCategory::Unhandled),
            (SzError::configuration("x"), ErrorCategory::Configuration),
            (
                SzError::replace_conflict("x"),
                ErrorCategory::ReplaceConflict,
            ),
            (
                SzError::environment_destroyed("x"),
                ErrorCategory::EnvironmentDestroyed,
            ),
            (SzError::unknown("x"), ErrorCategory::Unknown),
        ];

        for (err, expected_cat) in cases {
            let wrapper = AppError {
                source: Box::new(err),
            };
            assert!(
                wrapper.is_sz(expected_cat),
                "Wrapped error should match {:?}",
                expected_cat
            );
        }
    }
}

//! [`SzLogging`]'s associated functions over the Senzing 4.5.0 libSzLogging API.
//!
//! Every function is at most one native call per native concept. There is no Rust-side registry,
//! dispatch, cache or formatting: each registration passes its own [`CallbackSlot`] to native as
//! `user_data`, with [`on_log`] as the entry point.
//!
//! The only Rust-side state is a per-thread callback depth ([`inside_callback`]), the minimum needed
//! for soundness on 4.5.0: native neither drains nor tolerates sink changes made from inside a
//! callback, so the SDK must know when a drop or a sink change happens there.
//!
//! Functionality that needs Senzing >= 4.5.1 / 4.6.0 is stubbed; every stub is marked
//! `SZ-FUTURE(<C function>)`.

use crate::error::{SzError, SzResult};
use crate::ffi::logging as native;
use crate::logging::{
    SzLogCallback, SzLogCallbackOptions, SzLogCapture, SzLogFormat, SzLogLevel, SzLogOutput,
    SzLogRecord, SzLogRegistration, SzLogging, level_from_native, requires_newer_senzing,
};
use std::cell::Cell;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, Ordering};

/// What native holds as one registration's `user_data`: the closure and whether it may still be
/// called. `active` is cleared when the registration is dropped inside a callback, where the native
/// registration has to stay in place (see [`unregister`]).
pub(crate) struct CallbackSlot {
    active: AtomicBool,
    callback: SzLogCallback,
}

impl std::fmt::Debug for CallbackSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallbackSlot")
            .field("active", &self.active)
            .finish_non_exhaustive()
    }
}

impl CallbackSlot {
    fn new_raw(callback: SzLogCallback) -> NonNull<Self> {
        let slot = Box::new(Self {
            active: AtomicBool::new(true),
            callback,
        });
        NonNull::from(Box::leak(slot))
    }
}

thread_local! {
    /// How many [`on_log`] invocations are running on this thread. No destructor, so it is usable
    /// during thread teardown.
    static CALLBACK_DEPTH: Cell<usize> = const { Cell::new(0) };
}

/// True while this thread runs a callback registered through this SDK.
///
/// Callbacks registered outside this SDK (C/C++, another binding) are not seen; see the module
/// docs' closure-lifetime rules.
pub(crate) fn inside_callback() -> bool {
    CALLBACK_DEPTH.with(Cell::get) > 0
}

struct DepthGuard;

impl DepthGuard {
    fn enter() -> Self {
        CALLBACK_DEPTH.with(|d| d.set(d.get() + 1));
        Self
    }
}

impl Drop for DepthGuard {
    fn drop(&mut self) {
        CALLBACK_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

/// Refuses a sink-changing call made from inside a callback (4.5.0 would rebuild the sink list
/// native is iterating on this thread).
fn refuse_inside_callback(operation: &str) -> SzResult<()> {
    if inside_callback() {
        // SZ-FUTURE(GDEV-4960 sink changes from inside a callback)
        return Err(requires_newer_senzing(&format!(
            "{operation} from inside a log callback"
        )));
    }
    Ok(())
}

/// Native entry point for every Rust registration (`SzLogCallback`). `user_data` is that
/// registration's own [`CallbackSlot`]; nothing here is shared between registrations.
unsafe extern "C" fn on_log(
    level: c_int,
    module: *const c_char,
    message: *const c_char,
    user_data: *mut c_void,
) {
    if module.is_null() || message.is_null() || user_data.is_null() {
        return;
    }
    // Out of range, or OFF (a filter value, never a message level): drop.
    let Some(level) = SzLogLevel::from_native(level).filter(|l| *l != SzLogLevel::Off) else {
        return;
    };
    // SAFETY: user_data is a CallbackSlot from `CallbackSlot::new_raw`. It is freed only after
    // `SzLogging_unregisterCallback` returned outside any callback (see `unregister`), and is
    // otherwise leaked, so it is live whenever native can still call this registration.
    let slot = unsafe { &*user_data.cast::<CallbackSlot>() };
    if !slot.active.load(Ordering::Acquire) {
        return;
    }
    // SAFETY: native passes NUL-terminated strings valid for the duration of this call.
    let (module, message) = unsafe { (CStr::from_ptr(module), CStr::from_ptr(message)) };
    // SZ-FUTURE(SzLogging_registerCallbackEx SzLogRecord.timestamp_ns / thread_id)
    let record = SzLogRecord::new(level, module, message, None, None);
    let _depth = DepthGuard::enter();
    // AssertUnwindSafe: the closure is user-owned and only called through `&dyn Fn`; state it left
    // half-updated by a panic is its own (mutexes poison), as with `std::thread::spawn`.
    if let Err(payload) = catch_unwind(AssertUnwindSafe(|| (slot.callback)(&record))) {
        discard_panic(payload);
    }
}

/// Drops a caught panic payload without letting a panicking `Drop` of the payload unwind into
/// native code. Only a payload whose own drop panics is leaked.
fn discard_panic(payload: Box<dyn std::any::Any + Send>) {
    if let Err(nested) = catch_unwind(AssertUnwindSafe(move || drop(payload))) {
        std::mem::forget(nested);
    }
}

/// Unregisters `handle` and frees `slot`, or, inside a callback, deactivates and leaks it.
///
/// # Safety
///
/// `handle` and `slot` must come from one accepted registration, and this must be called once.
pub(crate) unsafe fn unregister(handle: NonNull<c_void>, slot: NonNull<CallbackSlot>) {
    // SAFETY: the slot is live until freed below.
    unsafe { slot.as_ref() }
        .active
        .store(false, Ordering::Release);
    if inside_callback() {
        // 4.5.0: unregistering here rebuilds the sink list native is iterating on this thread, and
        // the closure may still be running here or on other threads. Leave the (now inactive)
        // native registration in place and leak the slot.
        // SZ-FUTURE(SzLogging_registerCallbackEx release): unregister, and native releases the slot
        // after its last invocation.
        return;
    }
    // SAFETY: an accepted handle, unregistered exactly once.
    unsafe { native::SzLogging_unregisterCallback(handle.as_ptr()) };
    // Nothing can call the closure any more: with the GDEV-4960 fix unregister waited for in-flight
    // invocations; on 4.5.0 the documented usage rule guarantees there are none.
    // SAFETY: native no longer references the slot; it came from Box::leak.
    let slot = unsafe { Box::from_raw(slot.as_ptr()) };
    if let Err(payload) = catch_unwind(AssertUnwindSafe(move || drop(slot))) {
        discard_panic(payload);
    }
}

impl SzLogging {
    /// One process-wide native registration (`SzLogging_registerCallbackWithFormat`).
    fn register_process(
        options: SzLogCallbackOptions,
        callback: SzLogCallback,
    ) -> SzResult<SzLogRegistration> {
        refuse_inside_callback("registering a log callback")?;
        let slot = CallbackSlot::new_raw(callback);
        // SAFETY: on_log matches SzLogCallback; the slot stays allocated while native may call it.
        let handle = unsafe {
            native::SzLogging_registerCallbackWithFormat(
                Some(on_log),
                slot.as_ptr().cast::<c_void>(),
                options.min_level.to_native(),
                options.format.to_native(),
            )
        };
        match NonNull::new(handle) {
            Some(handle) => Ok(SzLogRegistration::new(handle, slot)),
            None => {
                // SAFETY: native refused, so it holds no reference to the slot.
                drop(unsafe { Box::from_raw(slot.as_ptr()) });
                // Level and format come from Rust enums and the callback is non-null, so native
                // refuses only when it is shutting down (process exit) or out of memory.
                Err(SzError::unrecoverable(
                    "SzLogging_registerCallback: registration refused (process exit in progress)",
                ))
            }
        }
    }

    /// Registers a callback for messages from every thread.
    ///
    /// Uses `SzLogging_registerCallbackWithFormat`. The returned [`SzLogRegistration`] unregisters
    /// on drop. While it lives, native lowers the effective level to `options.min_level` if needed.
    ///
    /// On Senzing 4.5.0, register before the first engine initialization or after `destroy()`
    /// (the [usage rule](crate::logging#the-senzing-450-usage-rule)).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::prelude::*;
    ///
    /// let options = SzLogCallbackOptions::new(SzLogLevel::Warn).format(SzLogFormat::Jsonl);
    /// let registration = SzLogging::register_callback(options, Box::new(|r| eprintln!("{r}")))?;
    /// drop(registration); // unregistered; the closure has been dropped
    /// # Ok::<(), SzError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// * `SzError::Configuration` - called from inside a log callback (needs Senzing >= 4.5.1 / 4.6.0)
    /// * `SzError::Unrecoverable` - native refused the registration (process exit in progress)
    pub fn register_callback(
        options: SzLogCallbackOptions,
        callback: SzLogCallback,
    ) -> SzResult<SzLogRegistration> {
        Self::register_process(options, callback)
    }

    /// Registers a callback for messages logged on the **calling OS thread** only.
    ///
    /// **Requires Senzing >= 4.5.1 / 4.6.0.** Senzing 4.5.0 accepts a thread-local registration
    /// but never delivers to it (fixed by GDEV-4960), so on 4.5.0 this returns
    /// `SzError::Configuration` rather than registering a callback that never fires. Until then,
    /// register a process-wide callback and group records by [`SzLogRecord::thread_hash`].
    ///
    /// The registration follows the OS thread: work the engine does on its own threads is not
    /// delivered, and the registration stays registered after its thread exits while OS thread ids
    /// can be reused, so drop it before the thread exits. While it lives, native lowers the
    /// effective level process-wide to `options.min_level` if needed.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::prelude::*;
    ///
    /// // Senzing >= 4.5.1 / 4.6.0; on 4.5.0 this returns SzError::Configuration.
    /// let registration = SzLogging::register_thread_local_callback(
    ///     SzLogLevel::Debug.into(),
    ///     Box::new(|r| eprintln!("this thread: {r}")),
    /// )?;
    /// # drop(registration);
    /// # Ok::<(), SzError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// * `SzError::Configuration` - on Senzing 4.5.0 (thread-local delivery needs the GDEV-4960
    ///   fix in Senzing >= 4.5.1 / 4.6.0)
    /// * `SzError::Unrecoverable` - native refused the registration (process exit in progress)
    pub fn register_thread_local_callback(
        options: SzLogCallbackOptions,
        callback: SzLogCallback,
    ) -> SzResult<SzLogRegistration> {
        let _ = (options, callback);
        // SZ-FUTURE(GDEV-4960 thread-local delivery): 4.5.0's SzLogging_registerThreadLocalCallback
        // accepts the registration but never delivers to it (it compares mismatched thread ids), so
        // refuse instead of registering a sink that never fires. Once fixed, register through
        // SzLogging_registerCallbackEx with SZ_LOG_SCOPE_THREAD (any format).
        Err(requires_newer_senzing(
            "thread-local log delivery (SzLogging_registerThreadLocalCallback, GDEV-4960 fix)",
        ))
    }

    /// Makes `callback` the default output, at `options.min_level` and in `options.format`
    /// (`SzLogging_setDefaultCallback`, then `SzLogging_setDefaultFormatter` for a format other than
    /// `Legacy`).
    ///
    /// There is no handle: the callback stays until [`set_default_output`](Self::set_default_output)
    /// or another `set_default_callback` replaces it. On Senzing 4.5.0 the replaced closure is
    /// leaked (there is no release hook), so set a default callback once rather than repeatedly.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::prelude::*;
    ///
    /// SzLogging::set_default_callback(SzLogLevel::Info.into(), Box::new(|r| println!("{r}")))?;
    /// SzLogging::set_default_output(SzLogOutput::Stderr)?; // replaces the callback
    /// # Ok::<(), SzError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// * `SzError::Configuration` - called from inside a log callback (needs Senzing >= 4.5.1 / 4.6.0)
    pub fn set_default_callback(
        options: SzLogCallbackOptions,
        callback: SzLogCallback,
    ) -> SzResult<()> {
        refuse_inside_callback("set_default_callback")?;
        // Leaked: 4.5.0 has no release hook, and freeing a replaced default callback would require
        // the SDK to track which closure is the current default.
        // SZ-FUTURE(SzLogging_setDefaultCallbackEx release)
        let slot = CallbackSlot::new_raw(callback);
        // SAFETY: on_log matches SzLogCallback; the slot is never freed. The return is always null.
        unsafe {
            native::SzLogging_setDefaultCallback(
                Some(on_log),
                slot.as_ptr().cast::<c_void>(),
                options.min_level.to_native(),
            );
        }
        if options.format != SzLogFormat::Legacy {
            // setDefaultCallback installs LEGACY; apply the requested format to the new default.
            // SZ-FUTURE(SzLogging_setDefaultCallbackEx): one call sets level and format.
            // SAFETY: plain value call with an in-range format.
            unsafe { native::SzLogging_setDefaultFormatter(options.format.to_native()) };
        }
        Ok(())
    }

    /// Sets the default output (`SzLogging_setDefaultOutput`). The default level is kept. On
    /// Senzing 4.5.0 the default format resets to `Legacy`, so call
    /// [`set_default_format`](Self::set_default_format) **after** this.
    ///
    /// For a file, the SDK first opens the path for append (creating it and any missing parent
    /// directories, as native does) and returns `BadInput` if that fails: Senzing 4.5.0 reports no
    /// status, so this is the only way to report an unusable path. The previous output is kept.
    ///
    /// **Flushing:** a file output is flushed when the output is replaced (any call to this method)
    /// or at process exit. On Senzing 4.5.0 `destroy()` does not flush it, so call
    /// `set_default_output(..)` after `destroy()` before reading the file (Senzing >= 4.5.1 flushes
    /// at destroy).
    ///
    /// When registered callbacks are your only sink, set [`SzLogOutput::Null`] so messages are not
    /// also written to stderr.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::prelude::*;
    ///
    /// SzLogging::set_default_output(SzLogOutput::file("/var/log/senzing/sz.log"))?;
    /// # Ok::<(), SzError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// * `SzError::BadInput` - [`SzLogOutput::Callback`] (get-only), an empty path, a path with a
    ///   NUL byte, or a file that cannot be opened for writing (the message names the path and the
    ///   I/O error)
    /// * `SzError::Configuration` - append mode ([`SzLogOutput::append_file`]), or called from inside
    ///   a log callback (both need Senzing >= 4.5.1 / 4.6.0)
    pub fn set_default_output(output: SzLogOutput) -> SzResult<()> {
        refuse_inside_callback("set_default_output")?;
        let (output_type, path) = match &output {
            SzLogOutput::Stderr => (native::SzLogOutputType_SZ_LOG_OUTPUT_STDERR, None),
            SzLogOutput::Stdout => (native::SzLogOutputType_SZ_LOG_OUTPUT_STDOUT, None),
            SzLogOutput::Null => (native::SzLogOutputType_SZ_LOG_OUTPUT_NULL, None),
            SzLogOutput::File { append: true, .. } => {
                // SZ-FUTURE(SZ_LOG_OUTPUT_FILE_APPEND)
                return Err(requires_newer_senzing(
                    "SzLogging_setDefaultOutput append mode (SZ_LOG_OUTPUT_FILE_APPEND)",
                ));
            }
            SzLogOutput::File {
                path,
                append: false,
            } => {
                let c_path = path_to_c_string(path)?;
                // SZ-FUTURE(int SzLogging_setDefaultOutput): remove this pre-check once the status
                // return lands (-2: the output could not be opened).
                check_log_file_writable(path)?;
                (native::SzLogOutputType_SZ_LOG_OUTPUT_FILE, Some(c_path))
            }
            SzLogOutput::Callback => {
                return Err(SzError::bad_input(
                    "SzLogOutput::Callback is reported by get_default_output only; \
                     use set_default_callback to install a callback",
                ));
            }
        };
        let param = path.as_ref().map_or(ptr::null(), |p| p.as_ptr());
        // SAFETY: param is null or a NUL-terminated path that outlives the call.
        unsafe { native::SzLogging_setDefaultOutput(output_type.cast_signed(), param) };
        // SZ-FUTURE(int SzLogging_setDefaultOutput): 4.5.0 returns void; a file that cannot be
        // opened is caught by `check_log_file_writable` above instead.
        Ok(())
    }

    /// The current default output (`SzLogging_getDefaultOutput`), including a file's path and mode.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::prelude::*;
    ///
    /// if let SzLogOutput::File { path, append } = SzLogging::get_default_output()? {
    ///     println!("logging to {} (append: {append})", path.display());
    /// }
    /// # Ok::<(), SzError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// * `SzError::Configuration` - requires Senzing >= 4.5.1 / 4.6.0 (`SzLogging_getDefaultOutput`)
    pub fn get_default_output() -> SzResult<SzLogOutput> {
        // SZ-FUTURE(SzLogging_getDefaultOutput)
        Err(requires_newer_senzing("SzLogging_getDefaultOutput"))
    }

    /// Sets the default output's format (`SzLogging_setDefaultFormatter`). Registered callbacks keep
    /// their own format. On Senzing 4.5.0, [`set_default_output`](Self::set_default_output) resets
    /// it to `Legacy`, so set the output first.
    ///
    /// Marks native logging as user-configured: from then on an init's `verbose_logging` no longer
    /// changes the default level or format.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::prelude::*;
    ///
    /// SzLogging::set_default_format(SzLogFormat::Jsonl)?;
    /// # Ok::<(), SzError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// * `SzError::Configuration` - called from inside a log callback (needs Senzing >= 4.5.1 / 4.6.0)
    pub fn set_default_format(format: SzLogFormat) -> SzResult<()> {
        refuse_inside_callback("set_default_format")?;
        // SAFETY: plain value call with an in-range format.
        unsafe { native::SzLogging_setDefaultFormatter(format.to_native()) };
        // SZ-FUTURE(int SzLogging_setDefaultFormatter): status return.
        Ok(())
    }

    /// The default output's format (`SzLogging_getDefaultFormatter`).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::prelude::*;
    ///
    /// println!("default format: {}", SzLogging::get_default_format()?);
    /// # Ok::<(), SzError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// * `SzError::Configuration` - requires Senzing >= 4.5.1 / 4.6.0 (`SzLogging_getDefaultFormatter`)
    pub fn get_default_format() -> SzResult<SzLogFormat> {
        // SZ-FUTURE(SzLogging_getDefaultFormatter)
        Err(requires_newer_senzing("SzLogging_getDefaultFormatter"))
    }

    /// Sets the default output's level (`SzLogging_setLogLevel`). Registered callbacks keep their
    /// own levels. Safe at any time, from any thread, including inside a callback.
    ///
    /// Marks native logging as user-configured, like
    /// [`set_default_format`](Self::set_default_format).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::prelude::*;
    ///
    /// SzLogging::set_default_log_level(SzLogLevel::Warn)?;
    /// # Ok::<(), SzError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// None on Senzing 4.5.0 (the native call returns no status).
    pub fn set_default_log_level(level: SzLogLevel) -> SzResult<()> {
        // SAFETY: plain value call with an in-range level. Safe at any time, also in a callback.
        unsafe { native::SzLogging_setLogLevel(level.to_native()) };
        // SZ-FUTURE(int SzLogging_setLogLevel): status return.
        Ok(())
    }

    /// The default output's level, exactly what [`set_default_log_level`](Self::set_default_log_level) set
    /// (`SzLogging_getDefaultLogLevel`).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::prelude::*;
    ///
    /// let verbose = SzLogging::get_default_log_level()? <= SzLogLevel::Debug;
    /// # let _ = verbose;
    /// # Ok::<(), SzError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// * `SzError::Configuration` - requires Senzing >= 4.5.1 / 4.6.0 (`SzLogging_getDefaultLogLevel`)
    pub fn get_default_log_level() -> SzResult<SzLogLevel> {
        // SZ-FUTURE(SzLogging_getDefaultLogLevel)
        Err(requires_newer_senzing("SzLogging_getDefaultLogLevel"))
    }

    /// The effective level (`SzLogging_getLogLevel`): the minimum over the default output and every
    /// registered callback. A message below it is not even formatted. Safe at any time.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::prelude::*;
    ///
    /// SzLogging::set_default_log_level(SzLogLevel::Error)?;
    /// let registration = SzLogging::register(SzLogLevel::Debug, |_r| {})?;
    /// assert_eq!(SzLogging::get_effective_log_level()?, SzLogLevel::Debug);
    /// # drop(registration);
    /// # Ok::<(), SzError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// * `SzError::Unknown` - native returned a value outside `SzLogLevel`
    pub fn get_effective_log_level() -> SzResult<SzLogLevel> {
        // SAFETY: plain value call.
        let value = unsafe { native::SzLogging_getLogLevel() };
        level_from_native(value, "SzLogging_getLogLevel")
    }

    /// [`register_callback`](Self::register_callback) with a closure.
    ///
    /// `options` is an [`SzLogLevel`] or an [`SzLogCallbackOptions`] (default format
    /// [`Bare`](SzLogFormat::Bare)).
    ///
    /// Bind the registration to a name: `let _ = SzLogging::register(..)` drops it, and so
    /// unregisters the callback, immediately.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::prelude::*;
    /// use std::sync::mpsc;
    ///
    /// let (tx, rx) = mpsc::sync_channel(1024);
    /// let registration = SzLogging::register(SzLogLevel::Info, move |r| {
    ///     let _ = tx.try_send(r.to_entry()); // never block the logging thread
    /// })?;
    /// drop(registration); // the closure (and `tx`) is dropped, so `rx` ends
    /// for entry in rx {
    ///     println!("{} {}", entry.level, entry);
    /// }
    /// # Ok::<(), SzError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// As [`register_callback`](Self::register_callback).
    pub fn register<F>(
        options: impl Into<SzLogCallbackOptions>,
        callback: F,
    ) -> SzResult<SzLogRegistration>
    where
        F: Fn(&SzLogRecord<'_>) + Send + Sync + 'static,
    {
        Self::register_callback(options.into(), Box::new(callback))
    }

    /// [`register_thread_local_callback`](Self::register_thread_local_callback) with a closure.
    ///
    /// **Requires Senzing >= 4.5.1 / 4.6.0**; returns `SzError::Configuration` on 4.5.0.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::prelude::*;
    ///
    /// // Senzing >= 4.5.1 / 4.6.0; on 4.5.0 this returns SzError::Configuration.
    /// let registration = SzLogging::register_thread_local(SzLogLevel::Trace, |r| eprintln!("{r}"))?;
    /// # drop(registration);
    /// # Ok::<(), SzError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// As [`register_thread_local_callback`](Self::register_thread_local_callback).
    pub fn register_thread_local<F>(
        options: impl Into<SzLogCallbackOptions>,
        callback: F,
    ) -> SzResult<SzLogRegistration>
    where
        F: Fn(&SzLogRecord<'_>) + Send + Sync + 'static,
    {
        Self::register_thread_local_callback(options.into(), Box::new(callback))
    }

    /// Captures the records logged on the calling thread until [`SzLogCapture::finish`].
    ///
    /// One thread-local registration whose closure owns the buffer. **Requires Senzing >= 4.5.1 /
    /// 4.6.0** (thread-local delivery, GDEV-4960); returns `SzError::Configuration` on 4.5.0.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # use sz_rust_sdk::helpers::ExampleEnvironment;
    /// # let env = ExampleEnvironment::initialize("doctest_capture_thread_logs")?;
    /// use sz_rust_sdk::prelude::*;
    ///
    /// let engine = env.get_engine()?;
    /// match SzLogging::capture_thread_logs(SzLogLevel::Debug) {
    ///     Ok(capture) => {
    ///         engine.add_record("TEST", "1", r#"{"NAME_FULL": "Robert Smith"}"#, None)?;
    ///         for entry in capture.finish() {
    ///             println!("{} {}: {}", entry.level, entry.module, entry.message);
    ///         }
    ///     }
    ///     // Senzing 4.5.0: thread-local delivery needs the GDEV-4960 fix.
    ///     Err(e) => eprintln!("thread capture unavailable: {e}"),
    /// }
    /// # Ok::<(), SzError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// As [`register_thread_local_callback`](Self::register_thread_local_callback).
    pub fn capture_thread_logs(options: impl Into<SzLogCallbackOptions>) -> SzResult<SzLogCapture> {
        let entries = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = std::sync::Arc::clone(&entries);
        let registration = Self::register_thread_local(options, move |r: &SzLogRecord<'_>| {
            sink.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(r.to_entry());
        })?;
        Ok(SzLogCapture::new(registration, entries))
    }

    /// [`set_default_callback`](Self::set_default_callback) with a closure.
    ///
    /// `options` is an [`SzLogLevel`] or an [`SzLogCallbackOptions`] (default format
    /// [`Bare`](SzLogFormat::Bare)). The closure stays the default output until it is replaced; on
    /// Senzing 4.5.0 a replaced closure is leaked, so set it once.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::prelude::*;
    ///
    /// SzLogging::set_default(SzLogLevel::Warn, |r| eprintln!("[{}] {r}", r.level()))?;
    /// SzLogging::set_default_log_level(SzLogLevel::Debug)?; // the default callback's level
    /// # Ok::<(), SzError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// As [`set_default_callback`](Self::set_default_callback).
    pub fn set_default<F>(options: impl Into<SzLogCallbackOptions>, callback: F) -> SzResult<()>
    where
        F: Fn(&SzLogRecord<'_>) + Send + Sync + 'static,
    {
        Self::set_default_callback(options.into(), Box::new(callback))
    }

    /// Forwards Senzing's log records at `min_level` and above to the [`log`] crate. Requires the
    /// `log` cargo feature.
    ///
    /// Registers one process-wide callback ([`register`](Self::register), format
    /// [`Bare`](SzLogFormat::Bare)) that calls `log::log!` for each record:
    ///
    /// - **target** `senzing::<module>`, for example `senzing::szstatic`, so `RUST_LOG=senzing=info`
    ///   (or a per-module filter) selects Senzing's records;
    /// - **level** via `log::Level::try_from` ([`Critical`](SzLogLevel::Critical) becomes
    ///   `log::Level::Error`);
    /// - **message** the record's message text.
    ///
    /// Records above `log::max_level()` are skipped before any formatting. Keep the returned
    /// registration for as long as records should be forwarded (`let _ = ..` drops it at once), and
    /// set the default output to [`SzLogOutput::Null`] when this callback is your only sink, or
    /// every message is also written to stderr. Install the logger first; the usage rule applies.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use sz_rust_sdk::prelude::*;
    ///
    /// # let settings = "{}";
    /// // install a `log` implementation first (env_logger, tracing-log, ...)
    /// SzLogging::set_default_output(SzLogOutput::Null)?; // the `log` backend is the only sink
    /// let forwarding = SzLogging::forward_to_log(SzLogLevel::Info)?;
    /// let env = SzEnvironmentCore::get_instance("my-app", settings, false)?;
    /// let engine = env.get_engine()?; // initialization is logged through `log`
    /// // ... use the engine ...
    /// drop(engine);
    /// env.destroy()?;
    /// drop(forwarding);
    /// # Ok::<(), SzError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// As [`register_callback`](Self::register_callback).
    #[cfg(feature = "log")]
    pub fn forward_to_log(min_level: SzLogLevel) -> SzResult<SzLogRegistration> {
        let options = SzLogCallbackOptions::new(min_level).format(SzLogFormat::Bare);
        Self::register(options, |record: &SzLogRecord<'_>| {
            let Ok(level) = log::Level::try_from(record.level()) else {
                return;
            };
            if level <= log::max_level() {
                let target = format!("senzing::{}", record.module());
                log::log!(target: &target, level, "{}", record.message());
            }
        })
    }
}

/// A path as the NUL-terminated byte string native opens. Rejects an empty path (4.5.0 ignores it
/// silently) and interior NUL bytes.
fn path_to_c_string(path: &Path) -> SzResult<CString> {
    if path.as_os_str().is_empty() {
        return Err(SzError::bad_input("log file path is empty"));
    }
    #[cfg(unix)]
    let bytes = {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().to_vec()
    };
    #[cfg(not(unix))]
    let bytes = path
        .to_str()
        .ok_or_else(|| SzError::bad_input(format!("log file path is not UTF-8: {path:?}")))?
        .as_bytes()
        .to_vec();
    CString::new(bytes)
        .map_err(|_| SzError::bad_input(format!("log file path contains a NUL byte: {path:?}")))
}

/// Argument validation for a file output on Senzing 4.5.0, whose `SzLogging_setDefaultOutput`
/// returns no status: opens `path` for append (creating it) the way native will, so a file native
/// cannot open is reported as `BadInput` instead of an ERROR on the previous output. Missing parent
/// directories are created first, as native (spdlog) does.
// SZ-FUTURE(int SzLogging_setDefaultOutput): remove once the status return lands.
fn check_log_file_writable(path: &Path) -> SzResult<()> {
    let cannot_open = |e: std::io::Error| {
        SzError::bad_input(format!("cannot open log file {}: {e}", path.display()))
    };
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(cannot_open)?;
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map(drop)
        .map_err(cannot_open)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;

    /// Calls the trampoline the way native does.
    fn deliver(slot: NonNull<CallbackSlot>, level: c_int, module: &CStr, message: &CStr) {
        // SAFETY: valid strings and a live slot.
        unsafe {
            on_log(
                level,
                module.as_ptr(),
                message.as_ptr(),
                slot.as_ptr().cast(),
            )
        };
    }

    fn free(slot: NonNull<CallbackSlot>) {
        // SAFETY: test-owned slot, freed once.
        drop(unsafe { Box::from_raw(slot.as_ptr()) });
    }

    #[test]
    fn test_trampoline_delivers_and_filters() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let slot = CallbackSlot::new_raw(Box::new(move |r: &SzLogRecord<'_>| {
            assert_eq!(r.message(), "x");
            assert_eq!(r.module(), "m");
            assert_eq!(r.level(), SzLogLevel::Info);
            assert_eq!(r.timestamp(), None);
            assert_eq!(r.thread_id(), None);
            assert!(inside_callback());
            counter.fetch_add(1, Ordering::SeqCst);
        }));
        deliver(slot, 2, c"m:h", c"x");
        deliver(slot, 99, c"m:h", c"x"); // level out of range: dropped
        deliver(slot, 6, c"m:h", c"x"); // OFF is never a message level: dropped
        // SAFETY: null arguments are rejected before any dereference.
        unsafe {
            on_log(2, ptr::null(), c"x".as_ptr(), slot.as_ptr().cast());
            on_log(2, c"m".as_ptr(), c"x".as_ptr(), ptr::null_mut());
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(!inside_callback(), "depth restored");

        // SAFETY: test-owned slot.
        unsafe { slot.as_ref() }
            .active
            .store(false, Ordering::SeqCst);
        deliver(slot, 2, c"m:h", c"x");
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "inactive slot is not called"
        );
        free(slot);
        assert_eq!(
            Arc::strong_count(&calls),
            1,
            "freeing the slot drops the closure"
        );
    }

    #[test]
    fn test_panic_does_not_cross_the_trampoline() {
        let slot = CallbackSlot::new_raw(Box::new(|_r: &SzLogRecord<'_>| {
            panic!("callback panic (expected by this test)");
        }));
        // An escaping panic would abort the test binary (extern "C").
        deliver(slot, 4, c"m:h", c"x");
        assert!(!inside_callback(), "depth restored after a panic");
        free(slot);
    }

    #[test]
    fn test_sink_changes_refused_inside_callback() {
        let results = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = Arc::clone(&results);
        let slot = CallbackSlot::new_raw(Box::new(move |_r: &SzLogRecord<'_>| {
            sink.lock().unwrap().push(refuse_inside_callback("op"));
        }));
        deliver(slot, 4, c"m:h", c"x");
        free(slot);
        let results = results.lock().unwrap();
        let err = results[0].as_ref().unwrap_err();
        assert!(matches!(err, SzError::Configuration(_)));
        assert!(
            err.to_string().contains("op from inside a log callback"),
            "{err}"
        );
        assert!(
            refuse_inside_callback("op").is_ok(),
            "allowed outside callbacks"
        );
    }

    #[test]
    fn test_path_to_c_string() {
        let c = path_to_c_string(Path::new("/tmp/sz logs/sz.log")).unwrap();
        assert_eq!(c.as_bytes(), b"/tmp/sz logs/sz.log");
        assert!(path_to_c_string(Path::new("")).unwrap_err().is_bad_input());
        assert!(
            path_to_c_string(Path::new("a\0b"))
                .unwrap_err()
                .is_bad_input()
        );
    }
}

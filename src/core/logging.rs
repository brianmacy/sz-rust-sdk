//! [`SzLogging`]'s associated functions over the Senzing 4.5.0 libSzLogging API.
//!
//! Every function is at most one native call per native concept. There is no Rust-side registry,
//! dispatch, cache or formatting: each registration passes its own [`CallbackShell`] to native as
//! `user_data`, with [`on_log`] as the entry point.
//!
//! The Rust-side state is the minimum needed for soundness on 4.5.0:
//!
//! - one [`CallbackShell`] per registration or default callback, **never freed** (see its docs):
//!   4.5.0 can call a callback after it was unregistered (it ignores unregister once static
//!   destruction has started, and never waits for invocations running on other threads);
//! - one process-wide lock ([`SINK_LOCK`]) serializing the SDK's sink-touching native calls: 4.5.0
//!   locks only `addSink`/`removeSink`, while `setDefaultCallback`, `setDefaultFormatter` and
//!   `SzLogging_setDefaultOutput` change the sink list unlocked (`setLogLevel` only reads it and
//!   sets atomic levels; it is serialized too);
//! - a per-thread callback depth ([`inside_callback`]): native neither drains nor tolerates sink
//!   changes made from inside a callback, so the SDK must know when a drop or a sink change
//!   happens there.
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
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// The `ACTIVE` bit of [`CallbackShell::state`]; the other bits count in-flight invocations.
const ACTIVE: usize = 1 << (usize::BITS - 1);

/// What native holds as one callback's `user_data`. **Leaked on purpose, never freed** (two words
/// per registration or default callback), so the pointer native holds stays valid for the rest of
/// the process, whatever native does with it.
///
/// The closure is owned separately and dropped as soon as the shell is deactivated and no
/// invocation is running it, so its captures (a channel `Sender`, ...) still go away promptly.
///
/// # Exactly-once drop
///
/// `state` is one word: the [`ACTIVE`] bit plus the number of in-flight invocations. Every change
/// is an atomic read-modify-write on that one word, so all changes are totally ordered.
///
/// - **Invocation** ([`invoke`](Self::invoke)): `fetch_add(1)`; run the closure only if the
///   returned value had `ACTIVE`; then `fetch_sub(1)`, and if that returned exactly `1` (no
///   `ACTIVE`, last in flight) take and drop the closure.
/// - **Deactivation** ([`deactivate`](Self::deactivate)): `fetch_and(!ACTIVE)`, and if that
///   returned exactly `ACTIVE` (active, nothing in flight) take and drop the closure.
///
/// *At most once:* the take is `callback.swap(null)`; only one swap can return the pointer.
///
/// *Never while running, never touched after the drop:* a take happens only right after a
/// modification that left `state == 0`. A running invocation holds a count from an increment that
/// saw `ACTIVE` until its decrement, so `state != 0` throughout. In the total order the `0`-making
/// change is therefore either before that increment (impossible: `ACTIVE` is never set again once
/// cleared, so the increment could not have seen it) or after the decrement, when the invocation
/// is done. Its `SeqCst` decrement happens-before the `0`-making change, which is sequenced before
/// the take, so the drop happens-after the invocation's last use of the closure.
///
/// *Eventually:* once deactivated, every later increment sees no `ACTIVE` and is matched by a
/// decrement, so the modification that brings the count to `0` (the deactivation itself, if idle)
/// takes the closure.
///
/// (Two separate atomics, `active` + `in_flight`, are not enough: a finishing invocation can
/// decrement to `0`, a new one increment and see `active`, deactivation then see one in flight,
/// and the finishing invocation see `!active` and drop the closure the new one is running.)
pub(crate) struct CallbackShell {
    state: AtomicUsize,
    callback: AtomicPtr<SzLogCallback>,
}

impl std::fmt::Debug for CallbackShell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.state.load(Ordering::SeqCst);
        f.debug_struct("CallbackShell")
            .field("active", &(state & ACTIVE != 0))
            .field("in_flight", &(state & !ACTIVE))
            .finish_non_exhaustive()
    }
}

impl CallbackShell {
    /// A new, active shell owning `callback`, leaked for the rest of the process.
    fn new(callback: SzLogCallback) -> &'static Self {
        Box::leak(Box::new(Self {
            state: AtomicUsize::new(ACTIVE),
            callback: AtomicPtr::new(Box::into_raw(Box::new(callback))),
        }))
    }

    /// The pointer native receives as `user_data`.
    fn user_data(&'static self) -> *mut c_void {
        ptr::from_ref(self).cast_mut().cast()
    }

    /// Runs the closure on `record` if the shell is active, then drops the closure if this was the
    /// last invocation of a deactivated shell. See the type docs for the protocol.
    fn invoke(&self, record: &SzLogRecord<'_>) {
        if self.state.fetch_add(1, Ordering::SeqCst) & ACTIVE != 0 {
            let callback = self.callback.load(Ordering::SeqCst);
            // SAFETY: non-null and live: it is taken only once `state` reached 0, and this
            // invocation holds a count acquired while ACTIVE was set (type docs).
            if let Some(callback) = unsafe { callback.as_ref() } {
                // AssertUnwindSafe: the closure is user-owned and only called through `&dyn Fn`;
                // state it left half-updated by a panic is its own (mutexes poison), as with
                // `std::thread::spawn`.
                if let Err(payload) = catch_unwind(AssertUnwindSafe(|| callback(record))) {
                    discard_panic(payload);
                }
            }
        }
        if self.state.fetch_sub(1, Ordering::SeqCst) == 1 {
            drop_callback(self.take());
        }
    }

    /// Clears `ACTIVE`: the closure is not called again. Returns the closure when nothing is
    /// running it (the caller drops it); otherwise the last running invocation drops it.
    fn deactivate(&self) -> Option<Box<SzLogCallback>> {
        if self.state.fetch_and(!ACTIVE, Ordering::SeqCst) == ACTIVE {
            self.take()
        } else {
            None
        }
    }

    /// Takes the closure; `None` if it was already taken.
    fn take(&self) -> Option<Box<SzLogCallback>> {
        let callback = self.callback.swap(ptr::null_mut(), Ordering::SeqCst);
        // SAFETY: a non-null pointer came from Box::into_raw in `new`, and the swap hands it out
        // exactly once.
        NonNull::new(callback).map(|p| unsafe { Box::from_raw(p.as_ptr()) })
    }
}

/// Drops a taken closure; a panic in its `Drop` is caught and discarded.
fn drop_callback(callback: Option<Box<SzLogCallback>>) {
    if let Some(callback) = callback
        && let Err(payload) = catch_unwind(AssertUnwindSafe(move || drop(callback)))
    {
        discard_panic(payload);
    }
}

/// Serializes every SDK call that reads or changes native's sink list. Holds the shell of the
/// current default callback, if the SDK installed one.
static SINK_LOCK: Mutex<SinkState> = Mutex::new(SinkState { default: None });

struct SinkState {
    /// The default callback the SDK installed, until the default output is replaced.
    default: Option<&'static CallbackShell>,
}

thread_local! {
    /// How many [`on_log`] invocations are running on this thread. No destructor, so it is usable
    /// during thread teardown.
    static CALLBACK_DEPTH: Cell<usize> = const { Cell::new(0) };
    /// True while this thread holds [`SINK_LOCK`]. No destructor.
    static HOLDS_SINK_LOCK: Cell<bool> = const { Cell::new(false) };
}

/// [`SINK_LOCK`], held by this thread.
struct SinkGuard {
    state: MutexGuard<'static, SinkState>,
}

impl Drop for SinkGuard {
    fn drop(&mut self) {
        HOLDS_SINK_LOCK.with(|h| h.set(false));
    }
}

/// Takes [`SINK_LOCK`], or returns `None` when **this thread already holds it**.
///
/// That happens when native logs synchronously during a locked call (for example
/// `SzLogging_setDefaultOutput` logs an ERROR when it cannot open the file) and a callback on this
/// thread calls [`SzLogging::set_default_log_level`] or [`SzLogging::get_effective_log_level`].
/// Re-locking would deadlock; the thread already has exclusive access, and those calls change no
/// sink-list structure, so they proceed. Sink-changing calls are refused inside callbacks first.
///
/// User callbacks never run under the lock, except when native logs synchronously during a locked
/// call as above. Replaced closures are dropped after it is released.
fn lock_sinks() -> Option<SinkGuard> {
    if HOLDS_SINK_LOCK.with(Cell::get) {
        return None;
    }
    // Poisoning: only SDK code runs under the lock (callbacks catch their panics), and the state
    // is a single pointer, never left half-updated.
    let state = SINK_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    HOLDS_SINK_LOCK.with(|h| h.set(true));
    Some(SinkGuard { state })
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

/// The error for a sink-changing call made from inside a callback (4.5.0 would rebuild the sink
/// list native is iterating on this thread).
fn inside_callback_error(operation: &str) -> SzError {
    // SZ-FUTURE(GDEV-4960 sink changes from inside a callback)
    requires_newer_senzing(&format!("{operation} from inside a log callback"))
}

/// Refuses a sink-changing call made from inside a callback.
fn refuse_inside_callback(operation: &str) -> SzResult<()> {
    if inside_callback() {
        return Err(inside_callback_error(operation));
    }
    Ok(())
}

/// [`lock_sinks`] for a sink-changing call: refused inside a callback, where this thread may
/// already hold the lock and native is iterating the sink list.
fn lock_sinks_for_change(operation: &str) -> SzResult<SinkGuard> {
    refuse_inside_callback(operation)?;
    lock_sinks().ok_or_else(|| inside_callback_error(operation))
}

/// Native entry point for every Rust callback (`SzLogCallback`). `user_data` is that callback's own
/// [`CallbackShell`]; nothing here is shared between registrations.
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
    // SAFETY: user_data is a CallbackShell from `CallbackShell::new`, which is never freed.
    let shell = unsafe { &*user_data.cast::<CallbackShell>() };
    // SAFETY: native passes NUL-terminated strings valid for the duration of this call.
    let (module, message) = unsafe { (CStr::from_ptr(module), CStr::from_ptr(message)) };
    // SZ-FUTURE(SzLogging_registerCallbackEx SzLogRecord.timestamp_ns / thread_id)
    let record = SzLogRecord::new(level, module, message, None, None);
    // Held across the closure's drop too: a registration it captured is then dropped as "inside a
    // callback", so it does not rebuild the sink list native is iterating.
    let _depth = DepthGuard::enter();
    shell.invoke(&record);
}

/// Drops a caught panic payload without letting a panicking `Drop` of the payload unwind into
/// native code. Only a payload whose own drop panics is leaked.
fn discard_panic(payload: Box<dyn std::any::Any + Send>) {
    if let Err(nested) = catch_unwind(AssertUnwindSafe(move || drop(payload))) {
        std::mem::forget(nested);
    }
}

/// Unregisters `handle` and deactivates `shell`; the closure is dropped as soon as nothing runs it.
///
/// Inside a callback the native registration is left in place (inactive): on 4.5.0 unregistering
/// there rebuilds the sink list native is iterating on this thread.
///
/// # Safety
///
/// `handle` must come from the accepted registration that `shell` was passed to, and this must be
/// called once.
pub(crate) unsafe fn unregister(handle: NonNull<c_void>, shell: &'static CallbackShell) {
    let callback = shell.deactivate();
    if !inside_callback()
        && let Some(_sinks) = lock_sinks()
    {
        // SAFETY: an accepted handle, unregistered exactly once. 4.5.0 ignores it once static
        // destruction has started and does not wait for running invocations; the shell stays
        // valid either way.
        unsafe { native::SzLogging_unregisterCallback(handle.as_ptr()) };
        // SZ-FUTURE(SzLogging_registerCallbackEx release): native reports the last invocation.
    }
    drop_callback(callback);
}

/// Deactivates a replaced default callback, outside [`SINK_LOCK`].
fn retire_default(previous: Option<&'static CallbackShell>) {
    if let Some(shell) = previous {
        drop_callback(shell.deactivate());
    }
}

impl SzLogging {
    /// One process-wide native registration (`SzLogging_registerCallbackWithFormat`).
    fn register_process(
        options: SzLogCallbackOptions,
        callback: SzLogCallback,
    ) -> SzResult<SzLogRegistration> {
        let sinks = lock_sinks_for_change("registering a log callback")?;
        let shell = CallbackShell::new(callback);
        // SAFETY: on_log matches SzLogCallback; the shell is never freed.
        let handle = unsafe {
            native::SzLogging_registerCallbackWithFormat(
                Some(on_log),
                shell.user_data(),
                options.min_level.to_native(),
                options.format.to_native(),
            )
        };
        drop(sinks);
        match NonNull::new(handle) {
            Some(handle) => Ok(SzLogRegistration::new(handle, shell)),
            None => {
                // Native refused and holds no reference; the two-word shell stays leaked.
                drop_callback(shell.deactivate());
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
    /// On Senzing 4.5.0, register before the first initialization of any subsystem or after
    /// `destroy()`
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
    /// or another `set_default_callback` replaces it. The replaced closure is then deactivated and
    /// dropped as soon as no invocation is running it.
    ///
    /// **Senzing 4.5.0, several logging threads:** give a default *callback* the
    /// [`Bare`](SzLogFormat::Bare), [`Legacy`](SzLogFormat::Legacy) or [`Jsonl`](SzLogFormat::Jsonl)
    /// format, not [`Default`](SzLogFormat::Default). Native's default callback sink has no lock
    /// and the `Default` pattern formatter rewrites a cached timestamp on every record, so threads
    /// logging at once race inside native (torn timestamps; formally undefined behavior). Registered
    /// callbacks (native formats `Default` as the message only) and the stderr, stdout, file and
    /// null outputs are not affected.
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
        let mut sinks = lock_sinks_for_change("set_default_callback")?;
        let shell = CallbackShell::new(callback);
        // SAFETY: on_log matches SzLogCallback; the shell is never freed. The return is always null.
        unsafe {
            native::SzLogging_setDefaultCallback(
                Some(on_log),
                shell.user_data(),
                options.min_level.to_native(),
            );
        }
        if options.format != SzLogFormat::Legacy {
            // setDefaultCallback installs LEGACY; apply the requested format to the new default.
            // SZ-FUTURE(SzLogging_setDefaultCallbackEx): one call sets level and format.
            // SAFETY: plain value call with an in-range format.
            unsafe { native::SzLogging_setDefaultFormatter(options.format.to_native()) };
        }
        let previous = sinks.state.default.replace(shell);
        drop(sinks);
        // Native no longer delivers to the replaced shell (outside a usage-rule break); deactivate
        // it so its closure is dropped once idle. Its memory stays valid.
        // SZ-FUTURE(SzLogging_setDefaultCallbackEx release)
        retire_default(previous);
        Ok(())
    }

    /// Sets the default output (`SzLogging_setDefaultOutput`). The default level is kept. On
    /// Senzing 4.5.0 the default format resets to `Legacy`, so call
    /// [`set_default_format`](Self::set_default_format) **after** this.
    ///
    /// For a file, the SDK first opens the path the way native will, for writing with truncation
    /// (creating it and any missing parent directories), and returns `BadInput` if that fails:
    /// Senzing 4.5.0 reports no status, so this is the only way to report an unusable path. The
    /// previous output is then kept. Native truncates the file anyway, so the check loses no data.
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
        let mut sinks = lock_sinks_for_change("set_default_output")?;
        // SAFETY: param is null or a NUL-terminated path that outlives the call.
        unsafe { native::SzLogging_setDefaultOutput(output_type.cast_signed(), param) };
        // SZ-FUTURE(int SzLogging_setDefaultOutput): 4.5.0 returns void; a file that cannot be
        // opened is caught by `check_log_file_writable` above instead, which opens it in native's
        // own mode. Native replaced the default sink, so a default callback is retired. Only a
        // change to the file between the check and native's open can still make native fail and
        // keep the old sink; a retired default callback then stays silent until the next default
        // is set.
        let previous = sinks.state.default.take();
        drop(sinks);
        retire_default(previous);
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
    /// **Senzing 4.5.0, several logging threads:** give a default *callback* the
    /// [`Bare`](SzLogFormat::Bare), [`Legacy`](SzLogFormat::Legacy) or [`Jsonl`](SzLogFormat::Jsonl)
    /// format, not [`Default`](SzLogFormat::Default). Native's default callback sink has no lock
    /// and the `Default` pattern formatter rewrites a cached timestamp on every record, so threads
    /// logging at once race inside native (torn timestamps; formally undefined behavior). Registered
    /// callbacks (native formats `Default` as the message only) and the stderr, stdout, file and
    /// null outputs are not affected.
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
        let sinks = lock_sinks_for_change("set_default_format")?;
        // SAFETY: plain value call with an in-range format.
        unsafe { native::SzLogging_setDefaultFormatter(format.to_native()) };
        drop(sinks);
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
    /// own levels. Safe at any time, from any thread, including inside a callback: native only
    /// reads the sink list and sets atomic levels, and the SDK serializes it against its other
    /// logging calls.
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
        // None: this thread already holds the lock (native is logging synchronously into a callback
        // during a locked call); it has exclusive access already, so proceed (see `lock_sinks`).
        let _sinks = lock_sinks();
        // SAFETY: plain value call with an in-range level. Changes levels only, no sink-list
        // structure, so it is also safe inside a callback.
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
    /// registered callback. A message below it is not even formatted. Safe at any time, including
    /// inside a callback; serialized against the SDK's other logging calls.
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
        let _sinks = lock_sinks(); // None: already held by this thread (see set_default_log_level)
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
    /// [`Bare`](SzLogFormat::Bare)). The closure stays the default output until it is replaced;
    /// a replaced closure is dropped as soon as no invocation is running it.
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
/// returns no status: opens `path` in native's own mode (write, create, truncate:
/// `basic_file_sink_mt(path, true)`), so a file native cannot open, including an append-only one,
/// is reported as `BadInput` instead of an ERROR on the previous output. Native truncates the file
/// right after, so truncating here loses nothing. Missing parent directories are created first, as
/// native (spdlog) does.
// SZ-FUTURE(int SzLogging_setDefaultOutput): remove once the status return lands.
fn check_log_file_writable(path: &Path) -> SzResult<()> {
    let cannot_open = |e: std::io::Error| {
        SzError::bad_input(format!("cannot open log file {}: {e}", path.display()))
    };
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(cannot_open)?;
    }
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
        .map(drop)
        .map_err(cannot_open)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    /// Calls the trampoline the way native does.
    fn deliver(shell: &'static CallbackShell, level: c_int, module: &CStr, message: &CStr) {
        // SAFETY: valid strings and a never-freed shell.
        unsafe { on_log(level, module.as_ptr(), message.as_ptr(), shell.user_data()) };
    }

    /// Counts drops of the closure that captures it, and records whether any drop happened inside
    /// a callback or while the closure was running.
    struct DropProbe {
        drops: Arc<AtomicUsize>,
        running: Arc<AtomicUsize>,
        bad_drop: Arc<AtomicBool>,
        dropped_inside_callback: Arc<AtomicBool>,
    }

    impl DropProbe {
        fn new() -> Self {
            Self {
                drops: Arc::default(),
                running: Arc::default(),
                bad_drop: Arc::default(),
                dropped_inside_callback: Arc::default(),
            }
        }

        fn share(&self) -> Self {
            Self {
                drops: Arc::clone(&self.drops),
                running: Arc::clone(&self.running),
                bad_drop: Arc::clone(&self.bad_drop),
                dropped_inside_callback: Arc::clone(&self.dropped_inside_callback),
            }
        }
    }

    impl Drop for DropProbe {
        fn drop(&mut self) {
            if self.running.load(Ordering::SeqCst) != 0 {
                self.bad_drop.store(true, Ordering::SeqCst);
            }
            self.dropped_inside_callback
                .store(inside_callback(), Ordering::SeqCst);
            self.drops.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn test_trampoline_delivers_and_filters() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let shell = CallbackShell::new(Box::new(move |r: &SzLogRecord<'_>| {
            assert_eq!(r.message(), "x");
            assert_eq!(r.module(), "m");
            assert_eq!(r.level(), SzLogLevel::Info);
            assert_eq!(r.timestamp(), None);
            assert_eq!(r.thread_id(), None);
            assert!(inside_callback());
            counter.fetch_add(1, Ordering::SeqCst);
        }));
        deliver(shell, 2, c"m:h", c"x");
        deliver(shell, 99, c"m:h", c"x"); // level out of range: dropped
        deliver(shell, 6, c"m:h", c"x"); // OFF is never a message level: dropped
        // SAFETY: null arguments are rejected before any dereference.
        unsafe {
            on_log(2, ptr::null(), c"x".as_ptr(), shell.user_data());
            on_log(2, c"m".as_ptr(), c"x".as_ptr(), ptr::null_mut());
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(!inside_callback(), "depth restored");

        let taken = shell.deactivate();
        assert!(taken.is_some(), "idle: deactivation hands the closure out");
        drop_callback(taken);
        assert_eq!(
            Arc::strong_count(&calls),
            1,
            "dropping it drops the captures"
        );
        deliver(shell, 2, c"m:h", c"x");
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "inactive shell is not called"
        );
        assert!(shell.deactivate().is_none(), "the closure is taken once");
        assert_eq!(shell.state.load(Ordering::SeqCst), 0, "no count leaked");
    }

    #[test]
    fn test_deactivate_drops_captures_so_channel_disconnects() {
        let (tx, rx) = std::sync::mpsc::channel();
        let shell = CallbackShell::new(Box::new(move |r: &SzLogRecord<'_>| {
            let _ = tx.send(r.message().into_owned());
        }));
        deliver(shell, 4, c"m:h", c"one");
        assert_eq!(rx.recv().unwrap(), "one");
        drop_callback(shell.deactivate());
        assert_eq!(
            rx.try_recv().unwrap_err(),
            std::sync::mpsc::TryRecvError::Disconnected
        );
    }

    /// Deactivated from inside its own invocation: the closure is dropped when that invocation
    /// returns (by the trampoline, still inside the callback), not leaked.
    #[test]
    fn test_deactivate_inside_own_invocation_drops_after_it_returns() {
        let probe = DropProbe::new();
        let held = probe.share();
        let me: Arc<std::sync::OnceLock<&'static CallbackShell>> = Arc::default();
        let own = Arc::clone(&me);
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let shell = CallbackShell::new(Box::new(move |_r: &SzLogRecord<'_>| {
            let _keep = &held;
            held.running.fetch_add(1, Ordering::SeqCst);
            counter.fetch_add(1, Ordering::SeqCst);
            let taken = own.get().unwrap().deactivate();
            assert!(taken.is_none(), "running: not handed out");
            held.running.fetch_sub(1, Ordering::SeqCst);
        }));
        me.set(shell).unwrap();
        deliver(shell, 4, c"m:h", c"x");
        assert_eq!(probe.drops.load(Ordering::SeqCst), 1, "dropped once idle");
        assert!(!probe.bad_drop.load(Ordering::SeqCst), "not while running");
        assert!(
            probe.dropped_inside_callback.load(Ordering::SeqCst),
            "dropped inside the callback context"
        );
        deliver(shell, 4, c"m:h", c"x");
        assert_eq!(calls.load(Ordering::SeqCst), 1, "never called again");
    }

    /// The shell state machine under contention: a few threads invoke while this one deactivates.
    /// The closure is dropped exactly once, never while running, and never called after the drop.
    ///
    /// Few threads and a short callback make the in-flight count pass through 0 often, which is
    /// where a split `active` + `in_flight` design drops a closure a new invocation is running
    /// (detected as `bad_drop`; see `CallbackShell`). Many short rounds vary where deactivation
    /// lands: against that split design this test failed 7 of 8 runs (about 0.7 s each).
    ///
    /// Rounds are capped by a time budget so a slow, oversubscribed runner (a 3-vCPU macOS VM)
    /// runs fewer rounds instead of taking an hour; a round that makes no progress for
    /// `STALL` panics with the shell state rather than hanging the test binary.
    #[test]
    fn test_shell_concurrent_invoke_and_deactivate() {
        const THREADS: usize = 3;
        const ROUNDS: usize = 20_000;
        const MIN_ROUNDS: usize = 200;
        const BUDGET: std::time::Duration = std::time::Duration::from_secs(5);
        const STALL: std::time::Duration = std::time::Duration::from_secs(30);
        let started = std::time::Instant::now();
        let (mut bad_drops, mut after_drops, mut late_calls) = (0, 0, 0);
        let mut rounds = 0;
        for round in 0..ROUNDS {
            if round >= MIN_ROUNDS && started.elapsed() > BUDGET {
                break;
            }
            rounds = round + 1;
            let round_started = std::time::Instant::now();
            let probe = DropProbe::new();
            let held = probe.share();
            let calls = Arc::new(AtomicUsize::new(0));
            let counter = Arc::clone(&calls);
            let after_drop = Arc::new(AtomicBool::new(false));
            let seen_after_drop = Arc::clone(&after_drop);
            let drops = Arc::clone(&probe.drops);
            let shell = CallbackShell::new(Box::new(move |_r: &SzLogRecord<'_>| {
                held.running.fetch_add(1, Ordering::SeqCst);
                if drops.load(Ordering::SeqCst) != 0 {
                    seen_after_drop.store(true, Ordering::SeqCst);
                }
                counter.fetch_add(1, Ordering::SeqCst);
                held.running.fetch_sub(1, Ordering::SeqCst);
            }));
            let stop = Arc::new(AtomicBool::new(false));
            let mut late = false;
            std::thread::scope(|s| {
                for _ in 0..THREADS {
                    let stop = Arc::clone(&stop);
                    s.spawn(move || {
                        while !stop.load(Ordering::SeqCst) {
                            deliver(shell, 4, c"m:h", c"x");
                        }
                    });
                }
                let stalled = |what: &str| {
                    assert!(
                        round_started.elapsed() < STALL,
                        "round {round} stalled {what}: calls={}, state={:#x}, drops={}",
                        calls.load(Ordering::SeqCst),
                        shell.state.load(Ordering::SeqCst),
                        probe.drops.load(Ordering::SeqCst)
                    );
                };
                while calls.load(Ordering::SeqCst) < round % 64 {
                    stalled("waiting for calls");
                    std::thread::yield_now();
                }
                drop_callback(shell.deactivate());
                // Wait until the last in-flight invocation dropped it, while delivery continues.
                while probe.drops.load(Ordering::SeqCst) == 0 {
                    stalled("waiting for the drop");
                    std::thread::yield_now();
                }
                let at_drop = calls.load(Ordering::SeqCst);
                for _ in 0..50 {
                    std::thread::yield_now();
                }
                late = calls.load(Ordering::SeqCst) != at_drop;
                stop.store(true, Ordering::SeqCst);
            });
            assert_eq!(probe.drops.load(Ordering::SeqCst), 1, "round {round}");
            assert_eq!(shell.state.load(Ordering::SeqCst), 0, "round {round}");
            bad_drops += usize::from(probe.bad_drop.load(Ordering::SeqCst));
            after_drops += usize::from(after_drop.load(Ordering::SeqCst));
            late_calls += usize::from(late);
        }
        assert_eq!(
            (bad_drops, after_drops, late_calls),
            (0, 0, 0),
            "rounds that dropped while running / ran after the drop / were called after the drop \
             ({rounds} rounds)"
        );
    }

    #[test]
    fn test_panic_does_not_cross_the_trampoline() {
        let shell = CallbackShell::new(Box::new(|_r: &SzLogRecord<'_>| {
            panic!("callback panic (expected by this test)");
        }));
        // An escaping panic would abort the test binary (extern "C").
        deliver(shell, 4, c"m:h", c"x");
        assert!(!inside_callback(), "depth restored after a panic");
        assert_eq!(shell.state.load(Ordering::SeqCst), ACTIVE, "count restored");
        drop_callback(shell.deactivate());
    }

    #[test]
    fn test_sink_changes_refused_inside_callback() {
        let results = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = Arc::clone(&results);
        let shell = CallbackShell::new(Box::new(move |_r: &SzLogRecord<'_>| {
            sink.lock().unwrap().push(refuse_inside_callback("op"));
        }));
        deliver(shell, 4, c"m:h", c"x");
        drop_callback(shell.deactivate());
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

    /// Native logs synchronously into a callback during a call that holds the SDK lock; the
    /// callback's `get_effective_log_level` must not self-deadlock, and a sink change is refused.
    #[test]
    fn test_level_calls_inside_callback_under_held_lock_do_not_deadlock() {
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let results = Arc::new(std::sync::Mutex::new(Vec::new()));
            let sink = Arc::clone(&results);
            let shell = CallbackShell::new(Box::new(move |_r: &SzLogRecord<'_>| {
                let mut out = sink.lock().unwrap();
                out.push(SzLogging::get_effective_log_level().map(drop));
                out.push(lock_sinks_for_change("op").map(drop));
            }));
            {
                let _held = lock_sinks().expect("not held yet");
                assert!(lock_sinks().is_none(), "held by this thread");
                deliver(shell, 4, c"m:h", c"x"); // as native's synchronous LOG_ERROR would
            }
            assert!(lock_sinks().is_some(), "released");
            drop_callback(shell.deactivate());
            let _ = done_tx.send(std::mem::take(&mut *results.lock().unwrap()));
        });
        let results = done_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("no self-deadlock");
        assert_eq!(results.len(), 2);
        assert!(results[0].is_ok(), "{:?}", results[0]);
        assert!(
            matches!(results[1], Err(SzError::Configuration(_))),
            "{:?}",
            results[1]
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

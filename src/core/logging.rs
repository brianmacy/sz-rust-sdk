//! Core implementation of the `SzLogging` trait over the Senzing 4.5.0 libSzLogging API.
//!
//! Every method is at most one native call per native concept. There is no Rust-side registry,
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
    SzLogCallback, SzLogCallbackOptions, SzLogFormat, SzLogLevel, SzLogOutput, SzLogRecord,
    SzLogRegistration, level_from_native, requires_newer_senzing,
};
use crate::traits::SzLogging;
use std::cell::Cell;
use std::ffi::{CStr, CString, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, Ordering};

/// Zero-sized: native holds every piece of logging state.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct SzLoggingCore;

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

/// The native entry point of every registration (`SzLogCallbackEx`): reads the record, then calls
/// the slot's closure with an [`SzLogRecord`] borrowing native's strings.
unsafe extern "C" fn on_log(record: *const native::SzLogRecord, user_data: *mut c_void) {
    if record.is_null() || user_data.is_null() {
        return;
    }
    // SAFETY: native passes a record valid for the duration of this call. Fields before
    // `session` exist in every Ex record; they are read through the pointer, never as a whole
    // struct, because an older libSz's record is shorter (see `log_record_session`).
    let (level, module, message, timestamp_ns, thread_id) = unsafe {
        (
            ptr::addr_of!((*record).level).read(),
            ptr::addr_of!((*record).module).read(),
            ptr::addr_of!((*record).message).read(),
            ptr::addr_of!((*record).timestamp_ns).read(),
            ptr::addr_of!((*record).thread_id).read(),
        )
    };
    if module.is_null() || message.is_null() {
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
    // SAFETY: native passes NUL-terminated strings valid for the duration of this call; the
    // session is read only when the record's size covers it.
    let (module, message, session) = unsafe {
        (
            CStr::from_ptr(module),
            CStr::from_ptr(message),
            native::log_record_session(record),
        )
    };
    let record = SzLogRecord::new(level, module, message, Some(timestamp_ns), Some(thread_id))
        .with_session(session);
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

impl SzLoggingCore {
    fn register(
        options: SzLogCallbackOptions,
        callback: SzLogCallback,
    ) -> SzResult<SzLogRegistration> {
        refuse_inside_callback("registering a log callback")?;
        let slot = CallbackSlot::new_raw(callback);
        // SAFETY: on_log matches SzLogCallbackEx; the slot stays allocated while native may call
        // it. No release hook: `unregister` frees the slot itself.
        let handle = unsafe {
            native::SzLogging_registerCallbackEx(
                Some(on_log),
                slot.as_ptr().cast::<c_void>(),
                None,
                options.min_level.to_native(),
                options.format.to_native(),
                native::SzLogScope_SZ_LOG_SCOPE_PROCESS.cast_signed(),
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
}

impl SzLogging for SzLoggingCore {
    fn register_callback(
        &self,
        options: SzLogCallbackOptions,
        callback: SzLogCallback,
    ) -> SzResult<SzLogRegistration> {
        Self::register(options, callback)
    }

    fn register_thread_local_callback(
        &self,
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

    fn set_default_callback(
        &self,
        options: SzLogCallbackOptions,
        callback: SzLogCallback,
    ) -> SzResult<()> {
        refuse_inside_callback("set_default_callback")?;
        // Leaked: freeing a replaced default callback would require the SDK to track which closure
        // is the current default. SZ-FUTURE(SzLogging_setDefaultCallbackEx release)
        let slot = CallbackSlot::new_raw(callback);
        // SAFETY: on_log matches SzLogCallbackEx; the slot is never freed. One call sets the
        // default level and format.
        let status = unsafe {
            native::SzLogging_setDefaultCallbackEx(
                Some(on_log),
                slot.as_ptr().cast::<c_void>(),
                None,
                options.min_level.to_native(),
                options.format.to_native(),
            )
        };
        if status != 0 {
            // SAFETY: refused (-1 / -3): native holds no reference to the slot.
            drop(unsafe { Box::from_raw(slot.as_ptr()) });
            return Err(SzError::unrecoverable(format!(
                "SzLogging_setDefaultCallbackEx refused the callback (status {status})"
            )));
        }
        Ok(())
    }

    fn set_default_output(&self, output: SzLogOutput) -> SzResult<()> {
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

    fn get_default_output(&self) -> SzResult<SzLogOutput> {
        // SZ-FUTURE(SzLogging_getDefaultOutput)
        Err(requires_newer_senzing("SzLogging_getDefaultOutput"))
    }

    fn set_default_format(&self, format: SzLogFormat) -> SzResult<()> {
        refuse_inside_callback("set_default_format")?;
        // SAFETY: plain value call with an in-range format.
        unsafe { native::SzLogging_setDefaultFormatter(format.to_native()) };
        // SZ-FUTURE(int SzLogging_setDefaultFormatter): status return.
        Ok(())
    }

    fn get_default_format(&self) -> SzResult<SzLogFormat> {
        // SZ-FUTURE(SzLogging_getDefaultFormatter)
        Err(requires_newer_senzing("SzLogging_getDefaultFormatter"))
    }

    fn set_default_log_level(&self, level: SzLogLevel) -> SzResult<()> {
        // SAFETY: plain value call with an in-range level. Safe at any time, also in a callback.
        unsafe { native::SzLogging_setLogLevel(level.to_native()) };
        // SZ-FUTURE(int SzLogging_setLogLevel): status return.
        Ok(())
    }

    fn get_default_log_level(&self) -> SzResult<SzLogLevel> {
        // SZ-FUTURE(SzLogging_getDefaultLogLevel)
        Err(requires_newer_senzing("SzLogging_getDefaultLogLevel"))
    }

    fn get_effective_log_level(&self) -> SzResult<SzLogLevel> {
        // SAFETY: plain value call.
        let value = unsafe { native::SzLogging_getLogLevel() };
        level_from_native(value, "SzLogging_getLogLevel")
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
    use std::ffi::c_int;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;

    /// Calls the trampoline the way native does.
    fn native_record(level: c_int, module: &CStr, message: &CStr) -> native::SzLogRecord {
        native::SzLogRecord {
            size: std::mem::size_of::<native::SzLogRecord>(),
            level,
            module: module.as_ptr(),
            message: message.as_ptr(),
            timestamp_ns: 7,
            thread_id: 42,
            session: ptr::null(),
        }
    }

    fn deliver(slot: NonNull<CallbackSlot>, level: c_int, module: &CStr, message: &CStr) {
        let record = native_record(level, module, message);
        // SAFETY: a valid record and a live slot.
        unsafe { on_log(&record, slot.as_ptr().cast()) };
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
            assert_eq!(r.timestamp_ns(), Some(7));
            assert_eq!(r.thread_id(), Some(42));
            assert_eq!(r.session(), None, "a process-level line names no session");
            assert!(inside_callback());
            counter.fetch_add(1, Ordering::SeqCst);
        }));
        deliver(slot, 2, c"m:h", c"x");
        deliver(slot, 99, c"m:h", c"x"); // level out of range: dropped
        deliver(slot, 6, c"m:h", c"x"); // OFF is never a message level: dropped
        let mut no_module = native_record(2, c"m", c"x");
        no_module.module = ptr::null();
        let record = native_record(2, c"m", c"x");
        // SAFETY: null arguments are rejected before any dereference.
        unsafe {
            on_log(&no_module, slot.as_ptr().cast());
            on_log(&record, ptr::null_mut());
            on_log(ptr::null(), slot.as_ptr().cast());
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
    fn test_trampoline_reads_session_only_when_size_covers_it() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        let slot = CallbackSlot::new_raw(Box::new(move |r: &SzLogRecord<'_>| {
            let session = r.session().map(|s| s.into_owned());
            sink.lock()
                .unwrap()
                .push((session.clone(), r.to_entry().session));
        }));
        let mut record = native_record(2, c"m:h", c"x");
        record.session = c"repoA".as_ptr();
        // SAFETY: a valid record and a live slot.
        unsafe { on_log(&record, slot.as_ptr().cast()) };
        record.size = std::mem::offset_of!(native::SzLogRecord, session);
        // SAFETY: as above; the shorter size hides the session field.
        unsafe { on_log(&record, slot.as_ptr().cast()) };
        free(slot);
        let repo = Some("repoA".to_string());
        assert_eq!(
            *seen.lock().unwrap(),
            vec![(repo.clone(), repo), (None, None)]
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

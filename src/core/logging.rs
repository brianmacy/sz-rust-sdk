//! Core implementation of the `SzLogging` trait over the v5 libSzLogging API.
//!
//! Every method is at most one native call per native concept. There is no Rust-side registry,
//! dispatch, cache or formatting: each registration passes its own [`CallbackSlot`] to native as
//! `user_data`, with [`on_log`] as the entry point and [`release_slot`] as the release hook.
//!
//! v5 native owns the end of every slot's life: it calls [`release_slot`] exactly once, after the
//! registration is removed and no invocation of it is in flight (on the thread that finishes the
//! last one, when the removal happened inside a callback). So every call is allowed at any time,
//! from any thread, including from inside a callback, and the SDK keeps no per-thread state.

use crate::error::{SzError, SzResult};
use crate::ffi::logging as native;
use crate::logging::{
    SzLogCallback, SzLogCallbackOptions, SzLogFormat, SzLogLevel, SzLogOutput, SzLogRecord,
    SzLogRegistration, check_status, level_from_native, status_error,
};
use crate::traits::SzLogging;
use std::ffi::{CStr, CString, c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, Ordering};

/// Zero-sized: native holds every piece of logging state.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct SzLoggingCore;

/// What native holds as one registration's `user_data`: the closure and whether it may still be
/// called. `active` is cleared when the registration is dropped, so the closure is not called
/// again even by an invocation that native had already started on another thread.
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
    // SAFETY: user_data is a CallbackSlot from `CallbackSlot::new_raw`; native frees it only
    // through `release_slot`, after this invocation has returned.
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
    // AssertUnwindSafe: the closure is user-owned and only called through `&dyn Fn`; state it left
    // half-updated by a panic is its own (mutexes poison), as with `std::thread::spawn`.
    if let Err(payload) = catch_unwind(AssertUnwindSafe(|| (slot.callback)(&record))) {
        discard_panic(payload);
    }
}

/// The native release hook (`SzLogRelease`) of every registration and default callback: frees the
/// slot, and with it the closure. Native calls it exactly once, when nothing can invoke the slot
/// any more. A panic in the closure's `Drop` is caught here.
unsafe extern "C" fn release_slot(user_data: *mut c_void) {
    if user_data.is_null() {
        return;
    }
    // SAFETY: user_data came from `CallbackSlot::new_raw` (Box::leak), and native releases it once.
    let slot = unsafe { Box::from_raw(user_data.cast::<CallbackSlot>()) };
    if let Err(payload) = catch_unwind(AssertUnwindSafe(move || drop(slot))) {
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

/// Deactivates `slot` and unregisters `handle`; native then releases the slot.
///
/// Outside any callback the slot (and the closure) has been freed when this returns. Inside a
/// callback native does not wait: it frees the slot when the last in-flight invocation returns.
///
/// # Safety
///
/// `handle` and `slot` must come from one accepted registration, and this must be called once.
pub(crate) unsafe fn unregister(handle: NonNull<c_void>, slot: NonNull<CallbackSlot>) {
    // SAFETY: native has not released the slot: that happens only after the unregister below.
    unsafe { slot.as_ref() }
        .active
        .store(false, Ordering::Release);
    // SAFETY: an accepted handle, unregistered exactly once. -1 cannot happen for it; on -3
    // (process exit) native keeps the registration and leaks the slot, which is all that is left
    // to do then.
    let _ = unsafe { native::SzLogging_unregisterCallback(handle.as_ptr()) };
}

/// Changes a registration's level (`SzLogging_setCallbackLevel`).
pub(crate) fn set_callback_level(handle: NonNull<c_void>, level: SzLogLevel) -> SzResult<()> {
    // SAFETY: a live handle and an in-range level.
    let status = unsafe { native::SzLogging_setCallbackLevel(handle.as_ptr(), level.to_native()) };
    check_status(status, "SzLogging_setCallbackLevel")
}

/// A registration's level (`SzLogging_getCallbackLevel`).
pub(crate) fn callback_level(handle: NonNull<c_void>) -> SzResult<SzLogLevel> {
    // SAFETY: a live handle.
    let value = unsafe { native::SzLogging_getCallbackLevel(handle.as_ptr()) };
    level_from_native(value, "SzLogging_getCallbackLevel")
}

impl SzLoggingCore {
    fn register(
        options: SzLogCallbackOptions,
        callback: SzLogCallback,
        scope: u32,
    ) -> SzResult<SzLogRegistration> {
        let slot = CallbackSlot::new_raw(callback);
        // SAFETY: on_log matches SzLogCallbackEx and release_slot SzLogRelease; native owns the
        // slot from here and frees it through release_slot.
        let handle = unsafe {
            native::SzLogging_registerCallbackEx(
                Some(on_log),
                slot.as_ptr().cast::<c_void>(),
                Some(release_slot),
                options.min_level.to_native(),
                options.format.to_native(),
                scope.cast_signed(),
            )
        };
        match NonNull::new(handle) {
            Some(handle) => Ok(SzLogRegistration::new(handle, slot)),
            None => {
                // SAFETY: native refused, so it never calls release; the slot is still ours.
                drop(unsafe { Box::from_raw(slot.as_ptr()) });
                // Level, format and scope come from Rust enums and the callback is non-null, so
                // native refuses only once process exit has started.
                Err(SzError::unrecoverable(
                    "SzLogging_registerCallbackEx: registration refused (process exit in progress)",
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
        Self::register(options, callback, native::SzLogScope_SZ_LOG_SCOPE_PROCESS)
    }

    fn register_thread_local_callback(
        &self,
        options: SzLogCallbackOptions,
        callback: SzLogCallback,
    ) -> SzResult<SzLogRegistration> {
        Self::register(options, callback, native::SzLogScope_SZ_LOG_SCOPE_THREAD)
    }

    fn set_default_callback(
        &self,
        options: SzLogCallbackOptions,
        callback: SzLogCallback,
    ) -> SzResult<()> {
        let slot = CallbackSlot::new_raw(callback);
        // SAFETY: on_log matches SzLogCallbackEx and release_slot SzLogRelease; native releases
        // the slot when this default callback is replaced. One call sets level and format.
        let status = unsafe {
            native::SzLogging_setDefaultCallbackEx(
                Some(on_log),
                slot.as_ptr().cast::<c_void>(),
                Some(release_slot),
                options.min_level.to_native(),
                options.format.to_native(),
            )
        };
        if status != 0 {
            // SAFETY: refused (-1 / -3): native never calls release, so the slot is still ours.
            drop(unsafe { Box::from_raw(slot.as_ptr()) });
        }
        check_status(status, "SzLogging_setDefaultCallbackEx")
    }

    fn set_default_output(&self, output: SzLogOutput) -> SzResult<()> {
        let (output_type, path) = match &output {
            SzLogOutput::Stderr => (native::SzLogOutputType_SZ_LOG_OUTPUT_STDERR, None),
            SzLogOutput::Stdout => (native::SzLogOutputType_SZ_LOG_OUTPUT_STDOUT, None),
            SzLogOutput::Null => (native::SzLogOutputType_SZ_LOG_OUTPUT_NULL, None),
            SzLogOutput::File { path, append } => {
                let output_type = if *append {
                    native::SzLogOutputType_SZ_LOG_OUTPUT_FILE_APPEND
                } else {
                    native::SzLogOutputType_SZ_LOG_OUTPUT_FILE
                };
                (output_type, Some(path_to_c_string(path)?))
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
        let status =
            unsafe { native::SzLogging_setDefaultOutput(output_type.cast_signed(), param) };
        let operation = match &output {
            SzLogOutput::File { path, .. } => {
                format!("SzLogging_setDefaultOutput({})", path.display())
            }
            _ => "SzLogging_setDefaultOutput".to_string(),
        };
        check_status(status, &operation)
    }

    fn get_default_output(&self) -> SzResult<SzLogOutput> {
        const OPERATION: &str = "SzLogging_getDefaultOutput";
        let mut required: usize = 0;
        // SAFETY: no buffer; native only writes `required`.
        let mut output =
            unsafe { native::SzLogging_getDefaultOutput(ptr::null_mut(), 0, &mut required) };
        let mut buffer: Vec<u8> = Vec::new();
        // The output can change between calls: retry until the buffer covers the current path.
        while required > buffer.len() {
            buffer.resize(required, 0);
            // SAFETY: `buffer` is writable for `buffer.len()` bytes.
            output = unsafe {
                native::SzLogging_getDefaultOutput(
                    buffer.as_mut_ptr().cast::<c_char>(),
                    buffer.len(),
                    &mut required,
                )
            };
        }
        let file = |append: bool| -> SzResult<SzLogOutput> {
            let path = CStr::from_bytes_until_nul(&buffer).map_err(|_| {
                SzError::unknown(format!("{OPERATION}: path is not NUL-terminated"))
            })?;
            Ok(SzLogOutput::File {
                path: path_from_c_str(path),
                append,
            })
        };
        match u32::try_from(output) {
            Ok(native::SzLogOutputType_SZ_LOG_OUTPUT_STDERR) => Ok(SzLogOutput::Stderr),
            Ok(native::SzLogOutputType_SZ_LOG_OUTPUT_STDOUT) => Ok(SzLogOutput::Stdout),
            Ok(native::SzLogOutputType_SZ_LOG_OUTPUT_NULL) => Ok(SzLogOutput::Null),
            Ok(native::SzLogOutputType_SZ_LOG_OUTPUT_CALLBACK) => Ok(SzLogOutput::Callback),
            Ok(native::SzLogOutputType_SZ_LOG_OUTPUT_FILE) => file(false),
            Ok(native::SzLogOutputType_SZ_LOG_OUTPUT_FILE_APPEND) => file(true),
            _ => Err(status_error(output, OPERATION)),
        }
    }

    fn set_default_format(&self, format: SzLogFormat) -> SzResult<()> {
        // SAFETY: plain value call with an in-range format.
        let status = unsafe { native::SzLogging_setDefaultFormatter(format.to_native()) };
        check_status(status, "SzLogging_setDefaultFormatter")
    }

    fn get_default_format(&self) -> SzResult<SzLogFormat> {
        const OPERATION: &str = "SzLogging_getDefaultFormatter";
        // SAFETY: plain value call.
        let value = unsafe { native::SzLogging_getDefaultFormatter() };
        if value < 0 {
            return Err(status_error(value, OPERATION));
        }
        SzLogFormat::from_native(value)
            .ok_or_else(|| SzError::unknown(format!("{OPERATION}: unexpected format {value}")))
    }

    fn set_default_log_level(&self, level: SzLogLevel) -> SzResult<()> {
        // SAFETY: plain value call with an in-range level.
        let status = unsafe { native::SzLogging_setLogLevel(level.to_native()) };
        check_status(status, "SzLogging_setLogLevel")
    }

    fn get_default_log_level(&self) -> SzResult<SzLogLevel> {
        // SAFETY: plain value call.
        let value = unsafe { native::SzLogging_getDefaultLogLevel() };
        level_from_native(value, "SzLogging_getDefaultLogLevel")
    }

    fn get_effective_log_level(&self) -> SzResult<SzLogLevel> {
        // SAFETY: plain value call.
        let value = unsafe { native::SzLogging_getLogLevel() };
        level_from_native(value, "SzLogging_getLogLevel")
    }
}

/// A path as the NUL-terminated byte string native opens. Rejects an empty path and interior NUL
/// bytes before native sees them.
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

/// The inverse of [`path_to_c_string`].
fn path_from_c_str(path: &CStr) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        PathBuf::from(std::ffi::OsStr::from_bytes(path.to_bytes()))
    }
    #[cfg(not(unix))]
    {
        PathBuf::from(path.to_string_lossy().into_owned())
    }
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
        // SAFETY: the slot came from new_raw and is released once, as native does.
        unsafe { release_slot(slot.as_ptr().cast()) };
        assert_eq!(
            Arc::strong_count(&calls),
            1,
            "the release hook drops the closure"
        );
        // SAFETY: a null user_data is ignored.
        unsafe { release_slot(ptr::null_mut()) };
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
        free(slot);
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
        assert_eq!(
            path_from_c_str(&c),
            PathBuf::from("/tmp/sz logs/sz.log"),
            "round trip"
        );
    }
}

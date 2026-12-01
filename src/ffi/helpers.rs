//! Helper functions for FFI operations
//!
//! The raw marshaling primitives (`str_to_c_string`, `sz_free`, `c_str_to_string`) delegate to the
//! shared `sz-rust-sdk-ffi` crate (github.com/brianmacy/sz-rust-sdk-ffi), also depended on by
//! Senzing's in-tree Rust binding layer. Everything else in this file (return-code checking and
//! taking the v5 result structs) is SDK-specific and stays local.
//!
//! v5 error model: every native function reports a failure through ONE thread-local last
//! exception (`SzEnvironment_getLastException` / `_getLastExceptionCode`), whatever the component.
//! The result structs (`SzStringResult`, `SzInt64Result`, `SzHandleResult`) carry a return code;
//! a non-zero code means "read the last exception".

use crate::error::{SzComponent, SzError, SzResult};
use libc::c_char;
use std::ffi::CString;

/// Converts a Rust string to a C string (Internal)
pub(crate) fn str_to_c_string(s: &str) -> SzResult<CString> {
    sz_rust_sdk_ffi::helpers::str_to_c_string(s).map_err(SzError::from)
}

/// Converts an engine-allocated C string to a Rust string and frees it.
///
/// # Safety
///
/// `ptr` must be null or a valid null-terminated C string allocated by the Senzing library.
pub(crate) unsafe fn c_str_to_string(ptr: *mut c_char) -> String {
    unsafe { sz_rust_sdk_ffi::helpers::c_str_to_string(ptr) }
}

/// The error for this thread's last native exception, attributed to `component`.
pub(crate) fn last_error(component: SzComponent) -> SzError {
    // SAFETY: plain value call, reads a thread-local.
    let code = unsafe { super::SzEnvironment_getLastExceptionCode() };
    SzError::from_code_with_message(code, component)
}

/// `Ok` for a zero return code; otherwise the last native exception.
pub(crate) fn check_rc(return_code: i64, component: SzComponent) -> SzResult<()> {
    if return_code == 0 {
        Ok(())
    } else {
        Err(last_error(component))
    }
}

/// Takes a string result: the response is always freed, and returned only on success.
pub(crate) fn take_string(
    result: super::SzStringResult,
    component: SzComponent,
) -> SzResult<String> {
    // SAFETY: the response is null or engine-allocated, and owned by the caller from here on.
    let response = unsafe { c_str_to_string(result.response) };
    check_rc(result.returnCode, component).map(|()| response)
}

/// Takes an integer result.
pub(crate) fn take_i64(result: super::SzInt64Result, component: SzComponent) -> SzResult<i64> {
    check_rc(result.returnCode, component).map(|()| result.response)
}

/// Takes a handle result (export or config handle).
pub(crate) fn take_handle(result: super::SzHandleResult, component: SzComponent) -> SzResult<u64> {
    check_rc(result.returnCode, component).map(|()| result.response)
}

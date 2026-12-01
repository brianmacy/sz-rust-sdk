//! Core implementation of SzDiagnostic trait over the v5 session-handle C API.

use super::session::SessionRef;
use crate::{
    error::{SzComponent, SzResult},
    ffi::helpers::str_to_c_string,
    traits::SzDiagnostic,
    types::{FeatureId, JsonString},
};

const DIAGNOSTIC: SzComponent = SzComponent::Diagnostic;

/// Core implementation of the SzDiagnostic trait: one session's repository.
///
/// Holds only its session's handle and name; once the session is closed every call returns
/// [`crate::error::SzError::SessionClosed`].
pub struct SzDiagnosticCore {
    session: SessionRef,
}

impl SzDiagnosticCore {
    pub(crate) fn new(session: SessionRef) -> Self {
        Self { session }
    }
}

impl SzDiagnostic for SzDiagnosticCore {
    fn check_repository_performance(&self, seconds_to_run: i64) -> SzResult<JsonString> {
        // SAFETY: plain value call.
        let result = unsafe {
            crate::ffi::SzDiagnostic_checkRepositoryPerformance_V5(
                self.session.handle,
                seconds_to_run,
            )
        };
        self.session.string(result, DIAGNOSTIC)
    }

    fn get_feature(&self, feature_id: FeatureId) -> SzResult<JsonString> {
        // SAFETY: plain value call.
        let result =
            unsafe { crate::ffi::SzDiagnostic_getFeature_V5(self.session.handle, feature_id) };
        self.session.string(result, DIAGNOSTIC)
    }

    fn get_repository_info(&self) -> SzResult<JsonString> {
        // SAFETY: plain value call.
        let result = unsafe { crate::ffi::SzDiagnostic_getRepositoryInfo_V5(self.session.handle) };
        self.session.string(result, DIAGNOSTIC)
    }

    fn purge_repository(&self, expected_repository_id: &str) -> SzResult<()> {
        let expected = str_to_c_string(expected_repository_id)?;
        // SAFETY: NUL-terminated string alive for the call.
        let return_code = unsafe {
            crate::ffi::SzDiagnostic_purgeRepository_V5(self.session.handle, expected.as_ptr())
        };
        self.session.check(return_code, DIAGNOSTIC)
    }
}

//! Core implementation of SzConfig trait over the v5 process-level config API (`SzConfig_*_V5`).

use crate::{
    error::{SzComponent, SzResult},
    ffi::helpers::{check_rc, str_to_c_string, take_handle, take_string},
    traits::SzConfig,
    types::JsonString,
};

const CONFIG: SzComponent = SzComponent::Config;

/// An in-memory config document, held by the environment (no session, no datastore).
///
/// The handle is an ID {environment epoch, index, generation}, never a pointer: once the
/// environment is destroyed every call fails cleanly, and dropping the config then is harmless.
pub struct SzConfigCore {
    handle: u64,
}

impl SzConfigCore {
    /// A new config from the template (`PIPELINE.RESOURCEPATH`): `SzConfig_create_V5`.
    pub(crate) fn create() -> SzResult<Self> {
        // SAFETY: plain value call.
        let handle = take_handle(unsafe { crate::ffi::SzConfig_create_V5() }, CONFIG)?;
        Ok(Self { handle })
    }

    /// A config loaded from its JSON definition: `SzConfig_load_V5`.
    pub(crate) fn load(config_definition: &str) -> SzResult<Self> {
        let definition = str_to_c_string(config_definition)?;
        // SAFETY: NUL-terminated string alive for the call.
        let result = unsafe { crate::ffi::SzConfig_load_V5(definition.as_ptr()) };
        Ok(Self {
            handle: take_handle(result, CONFIG)?,
        })
    }
}

impl SzConfig for SzConfigCore {
    fn export(&self) -> SzResult<JsonString> {
        // SAFETY: plain value call; a stale handle fails cleanly (SENZ9830).
        take_string(
            unsafe { crate::ffi::SzConfig_export_V5(self.handle) },
            CONFIG,
        )
    }

    fn get_data_source_registry(&self) -> SzResult<JsonString> {
        // SAFETY: plain value call.
        let result = unsafe { crate::ffi::SzConfig_getDataSourceRegistry_V5(self.handle) };
        take_string(result, CONFIG)
    }

    fn register_data_source(&self, data_source_code: &str) -> SzResult<JsonString> {
        let code = str_to_c_string(data_source_code)?;
        // SAFETY: NUL-terminated string alive for the call.
        let result =
            unsafe { crate::ffi::SzConfig_registerDataSource_V5(self.handle, code.as_ptr()) };
        take_string(result, CONFIG)
    }

    fn unregister_data_source(&self, data_source_code: &str) -> SzResult<()> {
        let code = str_to_c_string(data_source_code)?;
        // SAFETY: NUL-terminated string alive for the call.
        let return_code =
            unsafe { crate::ffi::SzConfig_unregisterDataSource_V5(self.handle, code.as_ptr()) };
        check_rc(return_code, CONFIG)
    }
}

impl Drop for SzConfigCore {
    fn drop(&mut self) {
        // A config closed by the environment's destroy is already gone: closing it again is a
        // harmless no-op natively, so the result carries nothing to act on.
        // SAFETY: plain value call.
        let _ = unsafe { crate::ffi::SzConfig_close_V5(self.handle) };
    }
}

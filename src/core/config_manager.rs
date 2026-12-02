//! Core implementation of SzConfigManager trait over the v5 session-handle C API
//! (`libSzConfigManager.h`): the registered configs of one session's repository, through the
//! session's own datastore.

use super::session::SessionRef;
use crate::{
    error::{SzComponent, SzResult},
    ffi::helpers::str_to_c_string,
    traits::{SzConfig, SzConfigManager},
    types::{ConfigId, JsonString},
};

const CONFIG_MGR: SzComponent = SzComponent::ConfigMgr;

/// Core implementation of the SzConfigManager trait.
///
/// Holds only its session's handle and name; once the session is closed every call returns
/// [`crate::error::SzError::SessionClosed`]. Editing a config document is process-level: see
/// [`crate::traits::SzEnvironment::create_config`].
pub struct SzConfigManagerCore {
    session: SessionRef,
}

impl SzConfigManagerCore {
    pub(crate) fn new(session: SessionRef) -> Self {
        Self { session }
    }
}

impl SzConfigManager for SzConfigManagerCore {
    fn create_config_from_id(&self, config_id: ConfigId) -> SzResult<Box<dyn SzConfig>> {
        // SAFETY: plain value call.
        let result =
            unsafe { crate::ffi::SzConfigManager_getConfig(*self.session.call(), config_id) };
        let definition = self.session.string(result, CONFIG_MGR)?;
        Ok(Box::new(super::config::SzConfigCore::load(&definition)?))
    }

    fn get_config_registry(&self) -> SzResult<JsonString> {
        // SAFETY: plain value call.
        let result = unsafe { crate::ffi::SzConfigManager_getConfigRegistry(*self.session.call()) };
        self.session.string(result, CONFIG_MGR)
    }

    fn get_default_config_id(&self) -> SzResult<ConfigId> {
        // SAFETY: plain value call.
        let result =
            unsafe { crate::ffi::SzConfigManager_getDefaultConfigID(*self.session.call()) };
        self.session.int(result, CONFIG_MGR)
    }

    fn register_config(
        &self,
        config_definition: &str,
        config_comment: Option<&str>,
    ) -> SzResult<ConfigId> {
        let definition = str_to_c_string(config_definition)?;
        let comment = str_to_c_string(config_comment.unwrap_or(""))?;
        // SAFETY: NUL-terminated strings alive for the call.
        let result = unsafe {
            crate::ffi::SzConfigManager_registerConfig(
                *self.session.call(),
                definition.as_ptr(),
                comment.as_ptr(),
            )
        };
        self.session.int(result, CONFIG_MGR)
    }

    fn replace_default_config_id(
        &self,
        current_default_config_id: ConfigId,
        new_default_config_id: ConfigId,
    ) -> SzResult<()> {
        // SAFETY: plain value call.
        let return_code = unsafe {
            crate::ffi::SzConfigManager_replaceDefaultConfigID(
                *self.session.call(),
                current_default_config_id,
                new_default_config_id,
            )
        };
        self.session.check(return_code, CONFIG_MGR)
    }

    fn set_default_config(
        &self,
        config_definition: &str,
        config_comment: Option<&str>,
    ) -> SzResult<ConfigId> {
        let config_id = self.register_config(config_definition, config_comment)?;
        self.set_default_config_id(config_id)?;
        Ok(config_id)
    }

    fn set_default_config_id(&self, config_id: ConfigId) -> SzResult<()> {
        // SAFETY: plain value call.
        let return_code = unsafe {
            crate::ffi::SzConfigManager_setDefaultConfigID(*self.session.call(), config_id)
        };
        self.session.check(return_code, CONFIG_MGR)
    }

    fn check_config_for_process(&self, config_definition: &str) -> SzResult<()> {
        let definition = str_to_c_string(config_definition)?;
        // SAFETY: NUL-terminated string alive for the call.
        let return_code = unsafe {
            crate::ffi::SzConfigManager_checkConfigForProcess(
                *self.session.call(),
                definition.as_ptr(),
            )
        };
        self.session.check(return_code, CONFIG_MGR)
    }
}

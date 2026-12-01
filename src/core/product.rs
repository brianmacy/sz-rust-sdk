//! Core implementation of SzProduct trait over the v5 process-level API (`SzProduct_*_V5`).

use crate::{
    error::{SzComponent, SzResult},
    ffi::helpers::take_string,
    traits::SzProduct,
    types::JsonString,
};

const PRODUCT: SzComponent = SzComponent::Product;

/// Core implementation of the SzProduct trait. Process-level: it needs an initialized
/// environment, never a session.
pub struct SzProductCore;

impl SzProduct for SzProductCore {
    fn get_license(&self) -> SzResult<JsonString> {
        // SAFETY: plain value call.
        take_string(unsafe { crate::ffi::SzProduct_getLicense_V5() }, PRODUCT)
    }

    fn get_version(&self) -> SzResult<JsonString> {
        // SAFETY: plain value call.
        take_string(unsafe { crate::ffi::SzProduct_getVersion_V5() }, PRODUCT)
    }
}

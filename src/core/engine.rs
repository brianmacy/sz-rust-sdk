//! Core implementation of SzEngine trait over the v5 session-handle C API (`libSzEngine.h`).

use super::session::{InFlight, SessionRef};
use crate::{
    error::{SzComponent, SzError, SzResult},
    ffi::helpers::str_to_c_string,
    flags::SzFlags,
    traits::SzEngine,
    types::*,
};
use std::collections::HashSet;
use std::ffi::{CString, c_char};

const ENGINE: SzComponent = SzComponent::Engine;

/// Core implementation of the SzEngine trait.
///
/// Holds only its session's handle and name: it never keeps the session alive. Once the session
/// is closed, every call returns [`SzError::SessionClosed`].
pub struct SzEngineCore {
    session: SessionRef,
}

impl SzEngineCore {
    pub(crate) fn new(session: SessionRef) -> Self {
        Self { session }
    }

    /// The handle for one native call (counted in flight until the statement ends).
    fn h(&self) -> InFlight<'_> {
        self.session.call()
    }

    fn string(&self, result: crate::ffi::SzStringResult) -> SzResult<JsonString> {
        self.session.string(result, ENGINE)
    }
}

/// An optional JSON argument as an optional C string (null when absent).
fn optional_json(json: Option<String>) -> SzResult<Option<CString>> {
    json.as_deref().map(str_to_c_string).transpose()
}

fn ptr_or_null(value: &Option<CString>) -> *const c_char {
    value.as_ref().map_or(std::ptr::null(), |c| c.as_ptr())
}

fn entity_list_json<'a>(ids: impl IntoIterator<Item = &'a EntityId>) -> String {
    let entities: Vec<_> = ids
        .into_iter()
        .map(|id| serde_json::json!({ "ENTITY_ID": id }))
        .collect();
    serde_json::json!({ "ENTITIES": entities }).to_string()
}

fn record_list_json<'a>(keys: impl IntoIterator<Item = (&'a str, &'a str)>) -> String {
    let records: Vec<_> = keys
        .into_iter()
        .map(|(ds, rid)| serde_json::json!({ "DATA_SOURCE": ds, "RECORD_ID": rid }))
        .collect();
    serde_json::json!({ "RECORDS": records }).to_string()
}

fn data_sources_json(codes: &HashSet<String>) -> String {
    let mut codes: Vec<&String> = codes.iter().collect();
    codes.sort();
    serde_json::json!({ "DATA_SOURCES": codes }).to_string()
}

fn bits(flags: Option<SzFlags>, default: SzFlags) -> i64 {
    flags.unwrap_or(default).bits() as i64
}

impl SzEngine for SzEngineCore {
    fn prime_engine(&self) -> SzResult<()> {
        // SAFETY: plain value call.
        let return_code = unsafe { crate::ffi::SzEngine_primeEngine(*self.h()) };
        self.session.check(return_code, ENGINE)
    }

    fn get_stats(&self) -> SzResult<JsonString> {
        // SAFETY: plain value call.
        self.string(unsafe { crate::ffi::SzEngine_getStats(*self.h()) })
    }

    /// Without [`SzFlags::WITH_INFO`] native builds no info document and the result is
    /// [`SZ_NO_INFO`].
    fn add_record(
        &self,
        data_source_code: &str,
        record_id: &str,
        record_definition: &str,
        flags: Option<SzFlags>,
    ) -> SzResult<JsonString> {
        let data_source = str_to_c_string(data_source_code)?;
        let record = str_to_c_string(record_id)?;
        let definition = str_to_c_string(record_definition)?;
        let flags = bits(flags, SzFlags::ADD_RECORD_DEFAULT_FLAGS);
        // SAFETY: NUL-terminated strings alive for the call.
        self.string(unsafe {
            crate::ffi::SzEngine_addRecord(
                *self.h(),
                data_source.as_ptr(),
                record.as_ptr(),
                definition.as_ptr(),
                flags,
            )
        })
    }

    fn get_record_preview(
        &self,
        record_definition: &str,
        flags: Option<SzFlags>,
    ) -> SzResult<JsonString> {
        let definition = str_to_c_string(record_definition)?;
        let flags = bits(flags, SzFlags::RECORD_DEFAULT_FLAGS);
        // SAFETY: NUL-terminated string alive for the call.
        self.string(unsafe {
            crate::ffi::SzEngine_getRecordPreview(*self.h(), definition.as_ptr(), flags)
        })
    }

    fn delete_record(
        &self,
        data_source_code: &str,
        record_id: &str,
        flags: Option<SzFlags>,
    ) -> SzResult<JsonString> {
        let data_source = str_to_c_string(data_source_code)?;
        let record = str_to_c_string(record_id)?;
        let flags = bits(flags, SzFlags::DELETE_RECORD_DEFAULT_FLAGS);
        // SAFETY: NUL-terminated strings alive for the call.
        self.string(unsafe {
            crate::ffi::SzEngine_deleteRecord(
                *self.h(),
                data_source.as_ptr(),
                record.as_ptr(),
                flags,
            )
        })
    }

    fn reevaluate_record(
        &self,
        data_source_code: &str,
        record_id: &str,
        flags: Option<SzFlags>,
    ) -> SzResult<JsonString> {
        let data_source = str_to_c_string(data_source_code)?;
        let record = str_to_c_string(record_id)?;
        let flags = bits(flags, SzFlags::REEVALUATE_RECORD_DEFAULT_FLAGS);
        // SAFETY: NUL-terminated strings alive for the call.
        self.string(unsafe {
            crate::ffi::SzEngine_reevaluateRecord(
                *self.h(),
                data_source.as_ptr(),
                record.as_ptr(),
                flags,
            )
        })
    }

    fn reevaluate_entity(
        &self,
        entity_id: EntityId,
        flags: Option<SzFlags>,
    ) -> SzResult<JsonString> {
        let flags = bits(flags, SzFlags::REEVALUATE_ENTITY_DEFAULT_FLAGS);
        // SAFETY: plain value call.
        self.string(unsafe { crate::ffi::SzEngine_reevaluateEntity(*self.h(), entity_id, flags) })
    }

    fn search_by_attributes(
        &self,
        attributes: &str,
        search_profile: Option<&str>,
        flags: Option<SzFlags>,
    ) -> SzResult<JsonString> {
        let attributes = str_to_c_string(attributes)?;
        let profile = search_profile.map(str_to_c_string).transpose()?;
        let flags = bits(flags, SzFlags::SEARCH_BY_ATTRIBUTES_DEFAULT_FLAGS);
        // SAFETY: NUL-terminated strings (or null: the default profile) alive for the call.
        self.string(unsafe {
            crate::ffi::SzEngine_searchByAttributes(
                *self.h(),
                attributes.as_ptr(),
                ptr_or_null(&profile),
                flags,
            )
        })
    }

    fn why_search(
        &self,
        attributes: &str,
        entity_id: EntityId,
        search_profile: Option<&str>,
        flags: Option<SzFlags>,
    ) -> SzResult<JsonString> {
        let attributes = str_to_c_string(attributes)?;
        let profile = search_profile.map(str_to_c_string).transpose()?;
        let flags = bits(flags, SzFlags::WHY_SEARCH_DEFAULT_FLAGS);
        // SAFETY: NUL-terminated strings (or null: the default profile) alive for the call.
        self.string(unsafe {
            crate::ffi::SzEngine_whySearch(
                *self.h(),
                attributes.as_ptr(),
                entity_id,
                ptr_or_null(&profile),
                flags,
            )
        })
    }

    fn get_entity(&self, entity_ref: EntityRef, flags: Option<SzFlags>) -> SzResult<JsonString> {
        let flags = bits(flags, SzFlags::ENTITY_DEFAULT_FLAGS);
        match entity_ref {
            EntityRef::Id(entity_id) => self.string(unsafe {
                // SAFETY: plain value call.
                crate::ffi::SzEngine_getEntityByEntityID(*self.h(), entity_id, flags)
            }),
            EntityRef::Record {
                data_source,
                record_id,
            } => {
                let data_source = str_to_c_string(data_source)?;
                let record = str_to_c_string(record_id)?;
                // SAFETY: NUL-terminated strings alive for the call.
                self.string(unsafe {
                    crate::ffi::SzEngine_getEntityByRecordID(
                        *self.h(),
                        data_source.as_ptr(),
                        record.as_ptr(),
                        flags,
                    )
                })
            }
        }
    }

    fn get_record(
        &self,
        data_source_code: &str,
        record_id: &str,
        flags: Option<SzFlags>,
    ) -> SzResult<JsonString> {
        let data_source = str_to_c_string(data_source_code)?;
        let record = str_to_c_string(record_id)?;
        let flags = bits(flags, SzFlags::RECORD_DEFAULT_FLAGS);
        // SAFETY: NUL-terminated strings alive for the call.
        self.string(unsafe {
            crate::ffi::SzEngine_getRecord(*self.h(), data_source.as_ptr(), record.as_ptr(), flags)
        })
    }

    fn find_interesting_entities(
        &self,
        entity_ref: EntityRef,
        flags: Option<SzFlags>,
    ) -> SzResult<JsonString> {
        let flags = bits(flags, SzFlags::FIND_INTERESTING_ENTITIES_DEFAULT_FLAGS);
        match entity_ref {
            EntityRef::Id(entity_id) => self.string(unsafe {
                // SAFETY: plain value call.
                crate::ffi::SzEngine_findInterestingEntitiesByEntityID(*self.h(), entity_id, flags)
            }),
            EntityRef::Record {
                data_source,
                record_id,
            } => {
                let data_source = str_to_c_string(data_source)?;
                let record = str_to_c_string(record_id)?;
                // SAFETY: NUL-terminated strings alive for the call.
                self.string(unsafe {
                    crate::ffi::SzEngine_findInterestingEntitiesByRecordID(
                        *self.h(),
                        data_source.as_ptr(),
                        record.as_ptr(),
                        flags,
                    )
                })
            }
        }
    }

    fn find_path_by_entity_id(
        &self,
        start_entity_id: EntityId,
        end_entity_id: EntityId,
        max_degrees: i64,
        avoid_entity_ids: Option<&HashSet<EntityId>>,
        required_data_sources: Option<&HashSet<String>>,
        flags: Option<SzFlags>,
    ) -> SzResult<JsonString> {
        let avoid = optional_json(avoid_entity_ids.map(|ids| {
            let mut ids: Vec<&EntityId> = ids.iter().collect();
            ids.sort();
            entity_list_json(ids)
        }))?;
        let required = optional_json(required_data_sources.map(data_sources_json))?;
        let flags = bits(flags, SzFlags::FIND_PATH_DEFAULT_FLAGS);
        // SAFETY: NUL-terminated strings (or null) alive for the call.
        self.string(unsafe {
            crate::ffi::SzEngine_findPathByEntityID(
                *self.h(),
                start_entity_id,
                end_entity_id,
                max_degrees,
                ptr_or_null(&avoid),
                ptr_or_null(&required),
                flags,
            )
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn find_path_by_record_id(
        &self,
        start_data_source_code: &str,
        start_record_id: &str,
        end_data_source_code: &str,
        end_record_id: &str,
        max_degrees: i64,
        avoid_record_keys: Option<&[(&str, &str)]>,
        required_data_sources: Option<&HashSet<String>>,
        flags: Option<SzFlags>,
    ) -> SzResult<JsonString> {
        let start_ds = str_to_c_string(start_data_source_code)?;
        let start_id = str_to_c_string(start_record_id)?;
        let end_ds = str_to_c_string(end_data_source_code)?;
        let end_id = str_to_c_string(end_record_id)?;
        let avoid =
            optional_json(avoid_record_keys.map(|keys| record_list_json(keys.iter().copied())))?;
        let required = optional_json(required_data_sources.map(data_sources_json))?;
        let flags = bits(flags, SzFlags::FIND_PATH_DEFAULT_FLAGS);
        // SAFETY: NUL-terminated strings (or null) alive for the call.
        self.string(unsafe {
            crate::ffi::SzEngine_findPathByRecordID(
                *self.h(),
                start_ds.as_ptr(),
                start_id.as_ptr(),
                end_ds.as_ptr(),
                end_id.as_ptr(),
                max_degrees,
                ptr_or_null(&avoid),
                ptr_or_null(&required),
                flags,
            )
        })
    }

    fn find_network_by_entity_id(
        &self,
        entity_list: &[EntityId],
        max_degrees: i64,
        build_out_degrees: i64,
        max_entities: i64,
        flags: Option<SzFlags>,
    ) -> SzResult<JsonString> {
        let entities = str_to_c_string(&entity_list_json(entity_list))?;
        let flags = bits(flags, SzFlags::FIND_NETWORK_DEFAULT_FLAGS);
        // SAFETY: NUL-terminated string alive for the call.
        self.string(unsafe {
            crate::ffi::SzEngine_findNetworkByEntityID(
                *self.h(),
                entities.as_ptr(),
                max_degrees,
                build_out_degrees,
                max_entities,
                flags,
            )
        })
    }

    fn find_network_by_record_id(
        &self,
        record_keys: &[(&str, &str)],
        max_degrees: i64,
        build_out_degrees: i64,
        max_entities: i64,
        flags: Option<SzFlags>,
    ) -> SzResult<JsonString> {
        let records = str_to_c_string(&record_list_json(record_keys.iter().copied()))?;
        let flags = bits(flags, SzFlags::FIND_NETWORK_DEFAULT_FLAGS);
        // SAFETY: NUL-terminated string alive for the call.
        self.string(unsafe {
            crate::ffi::SzEngine_findNetworkByRecordID(
                *self.h(),
                records.as_ptr(),
                max_degrees,
                build_out_degrees,
                max_entities,
                flags,
            )
        })
    }

    fn why_entities(
        &self,
        entity_id1: EntityId,
        entity_id2: EntityId,
        flags: Option<SzFlags>,
    ) -> SzResult<JsonString> {
        let flags = bits(flags, SzFlags::WHY_ENTITIES_DEFAULT_FLAGS);
        // SAFETY: plain value call.
        self.string(unsafe {
            crate::ffi::SzEngine_whyEntities(*self.h(), entity_id1, entity_id2, flags)
        })
    }

    fn why_records(
        &self,
        data_source_code1: &str,
        record_id1: &str,
        data_source_code2: &str,
        record_id2: &str,
        flags: Option<SzFlags>,
    ) -> SzResult<JsonString> {
        let ds1 = str_to_c_string(data_source_code1)?;
        let id1 = str_to_c_string(record_id1)?;
        let ds2 = str_to_c_string(data_source_code2)?;
        let id2 = str_to_c_string(record_id2)?;
        let flags = bits(flags, SzFlags::WHY_RECORDS_DEFAULT_FLAGS);
        // SAFETY: NUL-terminated strings alive for the call.
        self.string(unsafe {
            crate::ffi::SzEngine_whyRecords(
                *self.h(),
                ds1.as_ptr(),
                id1.as_ptr(),
                ds2.as_ptr(),
                id2.as_ptr(),
                flags,
            )
        })
    }

    fn why_record_in_entity(
        &self,
        data_source_code: &str,
        record_id: &str,
        flags: Option<SzFlags>,
    ) -> SzResult<JsonString> {
        let data_source = str_to_c_string(data_source_code)?;
        let record = str_to_c_string(record_id)?;
        let flags = bits(flags, SzFlags::WHY_RECORDS_DEFAULT_FLAGS);
        // SAFETY: NUL-terminated strings alive for the call.
        self.string(unsafe {
            crate::ffi::SzEngine_whyRecordInEntity(
                *self.h(),
                data_source.as_ptr(),
                record.as_ptr(),
                flags,
            )
        })
    }

    fn how_entity(&self, entity_id: EntityId, flags: Option<SzFlags>) -> SzResult<JsonString> {
        let flags = bits(flags, SzFlags::HOW_ENTITY_DEFAULT_FLAGS);
        // SAFETY: plain value call.
        self.string(unsafe { crate::ffi::SzEngine_howEntity(*self.h(), entity_id, flags) })
    }

    fn get_virtual_entity(
        &self,
        record_keys: &[(String, String)],
        flags: Option<SzFlags>,
    ) -> SzResult<JsonString> {
        if record_keys.is_empty() {
            return Err(SzError::configuration("No record keys provided"));
        }
        let records = str_to_c_string(&record_list_json(
            record_keys
                .iter()
                .map(|(ds, rid)| (ds.as_str(), rid.as_str())),
        ))?;
        let flags = bits(flags, SzFlags::VIRTUAL_ENTITY_DEFAULT_FLAGS);
        // SAFETY: NUL-terminated string alive for the call.
        self.string(unsafe {
            crate::ffi::SzEngine_getVirtualEntity(*self.h(), records.as_ptr(), flags)
        })
    }

    fn process_redo_record(
        &self,
        redo_record: &str,
        flags: Option<SzFlags>,
    ) -> SzResult<JsonString> {
        let redo = str_to_c_string(redo_record)?;
        let flags = bits(flags, SzFlags::REDO_DEFAULT_FLAGS);
        // SAFETY: NUL-terminated string alive for the call.
        self.string(unsafe {
            crate::ffi::SzEngine_processRedoRecord(*self.h(), redo.as_ptr(), flags)
        })
    }

    fn get_redo_record(&self) -> SzResult<JsonString> {
        // SAFETY: plain value call.
        self.string(unsafe { crate::ffi::SzEngine_getRedoRecord(*self.h()) })
    }

    fn count_redo_records(&self) -> SzResult<i64> {
        // SAFETY: plain value call.
        let result = unsafe { crate::ffi::SzEngine_countRedoRecords(*self.h()) };
        self.session.int(result, ENGINE)
    }

    fn export_json_entity_report(&self, flags: Option<SzFlags>) -> SzResult<ExportHandle> {
        let flags = flags.unwrap_or_default().bits() as i64;
        // SAFETY: plain value call.
        let result = unsafe { crate::ffi::SzEngine_exportJSONEntityReport(*self.h(), flags) };
        self.session.handle_result(result, ENGINE)
    }

    fn export_csv_entity_report(
        &self,
        csv_column_list: &str,
        flags: Option<SzFlags>,
    ) -> SzResult<ExportHandle> {
        let columns = str_to_c_string(csv_column_list)?;
        let flags = flags.unwrap_or_default().bits() as i64;
        // SAFETY: NUL-terminated string alive for the call.
        let result = unsafe {
            crate::ffi::SzEngine_exportCSVEntityReport(*self.h(), columns.as_ptr(), flags)
        };
        self.session.handle_result(result, ENGINE)
    }

    fn fetch_next(&self, export_handle: ExportHandle) -> SzResult<JsonString> {
        // SAFETY: plain value call; native rejects a foreign, stale or closed export ID.
        self.string(unsafe { crate::ffi::SzEngine_fetchNext(*self.h(), export_handle) })
    }

    fn close_export_report(&self, export_handle: ExportHandle) -> SzResult<()> {
        // SAFETY: plain value call; native rejects a foreign, stale or closed export ID.
        let return_code =
            unsafe { crate::ffi::SzEngine_closeExportReport(*self.h(), export_handle) };
        self.session.check(return_code, ENGINE)
    }
}

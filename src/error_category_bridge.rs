//! Hand-written adapter from the error category libSz names at runtime to this crate's rich
//! `SzError` enum and `ErrorCategory` hierarchy.
//!
//! libSz names each error code's category (`SzError_getCategory`) and each category's parent
//! (`SzError_getCategories`, libSzError.h). No code or category table lives in this crate: an error
//! maps to the `SzError` variant of its category name, else of the nearest ancestor category that has
//! one, ending at `SzError::Unknown` (the root, `SzError`). A category libSz adds later therefore maps
//! to an ancestor's variant with no change here (e.g. `SzCloseTimedOutError`, which has no variant of
//! its own, is `Retryable`).

use std::collections::HashMap;
use std::sync::OnceLock;

use sz_rust_sdk_ffi::helpers::{error_categories_json, error_category};

use crate::error::{ErrorCategory, ErrorContext, SzError};

/// The root category: every parent chain ends here; an unknown code's category.
const ROOT: &str = "SzError";

/// The `SzError` variant constructor for a category name, when this crate has one.
fn variant(category: &str) -> Option<fn(ErrorContext) -> SzError> {
    Some(match category {
        ROOT => SzError::Unknown,
        "SzBadInputError" => SzError::BadInput,
        "SzNotFoundError" => SzError::NotFound,
        "SzUnknownDataSourceError" => SzError::UnknownDataSource,
        "SzConfigurationError" => SzError::Configuration,
        "SzReplaceConflictError" => SzError::ReplaceConflict,
        "SzRetryableError" => SzError::Retryable,
        "SzDatabaseConnectionLostError" => SzError::DatabaseConnectionLost,
        "SzDatabaseTransientError" => SzError::DatabaseTransient,
        "SzRetryTimeoutExceededError" => SzError::RetryTimeoutExceeded,
        "SzUnrecoverableError" => SzError::Unrecoverable,
        "SzDatabaseError" => SzError::Database,
        "SzLicenseError" => SzError::License,
        "SzNotInitializedError" => SzError::NotInitialized,
        "SzUnhandledError" => SzError::Unhandled,
        "SzSessionClosedError" => SzError::SessionClosed,
        "SzSessionCapReachedError" => SzError::SessionCapReached,
        "SzSessionFaultedError" => SzError::SessionFaulted,
        "SzCloseInCallError" => SzError::CloseInCall,
        _ => return None,
    })
}

/// The [`ErrorCategory`] of a category name, when this crate has one (the root has none).
fn category_of(category: &str) -> Option<ErrorCategory> {
    Some(match category {
        "SzBadInputError" => ErrorCategory::BadInput,
        "SzNotFoundError" => ErrorCategory::NotFound,
        "SzUnknownDataSourceError" => ErrorCategory::UnknownDataSource,
        "SzConfigurationError" => ErrorCategory::Configuration,
        "SzReplaceConflictError" => ErrorCategory::ReplaceConflict,
        "SzRetryableError" => ErrorCategory::Retryable,
        "SzDatabaseConnectionLostError" => ErrorCategory::DatabaseConnectionLost,
        "SzDatabaseTransientError" => ErrorCategory::DatabaseTransient,
        "SzRetryTimeoutExceededError" => ErrorCategory::RetryTimeoutExceeded,
        "SzUnrecoverableError" => ErrorCategory::Unrecoverable,
        "SzDatabaseError" => ErrorCategory::Database,
        "SzLicenseError" => ErrorCategory::License,
        "SzNotInitializedError" => ErrorCategory::NotInitialized,
        "SzUnhandledError" => ErrorCategory::Unhandled,
        "SzSessionClosedError" => ErrorCategory::SessionClosed,
        "SzSessionCapReachedError" => ErrorCategory::SessionCapReached,
        "SzSessionFaultedError" => ErrorCategory::SessionFaulted,
        "SzCloseInCallError" => ErrorCategory::CloseInCall,
        _ => return None,
    })
}

/// Each category libSz lists and its parent (`None` for the root), parsed once.
fn parents() -> &'static HashMap<String, Option<String>> {
    static PARENTS: OnceLock<HashMap<String, Option<String>>> = OnceLock::new();
    PARENTS.get_or_init(|| parse_parents(error_categories_json()))
}

/// Parse `{"categories":[{"name":..,"parent":..}]}` into a category -> parent map (empty when the
/// document does not parse: every category then maps to itself or the root).
fn parse_parents(json: &str) -> HashMap<String, Option<String>> {
    let doc: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    doc.get("categories")
        .and_then(serde_json::Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|entry| {
                    let name = entry.get("name")?.as_str()?.to_string();
                    let parent = entry
                        .get("parent")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string);
                    Some((name, parent))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `category`, then each parent up to the root (the name alone when libSz does not list it). Stops
/// on a loop.
fn chain(category: &str) -> Vec<&str> {
    let mut chain = vec![category];
    while let Some(Some(parent)) = parents().get(*chain.last().unwrap_or(&ROOT)) {
        if chain.contains(&parent.as_str()) {
            break;
        }
        chain.push(parent);
    }
    chain
}

/// Maps a category name to its `SzError` variant, or its nearest ancestor's.
fn map_category(category: &str, ctx: ErrorContext) -> SzError {
    let build = chain(category)
        .into_iter()
        .find_map(variant)
        .unwrap_or(SzError::Unknown);
    build(ctx)
}

/// Maps a Senzing error code to the [`SzError`] variant of the category libSz names for it.
pub(super) fn map_error_code(error_code: i64, ctx: ErrorContext) -> SzError {
    map_category(error_category(error_code), ctx)
}

/// The error hierarchy (most specific to most general) for a given error code: the categories of
/// its libSz parent chain this crate has, without the root (empty for an unknown code).
pub(super) fn get_error_hierarchy(error_code: i64) -> Vec<ErrorCategory> {
    chain(error_category(error_code))
        .into_iter()
        .filter_map(category_of)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::SzComponent;

    fn ctx() -> ErrorContext {
        ErrorContext::with_code("test".to_string(), 1, SzComponent::Engine)
    }

    #[test]
    fn code_999_maps_to_license() {
        // Mirrors the SzError::from_code_with_message doctest in error.rs.
        assert!(matches!(map_error_code(999, ctx()), SzError::License(_)));
    }

    #[test]
    fn unknown_code_falls_back_to_base_hierarchy() {
        assert_eq!(get_error_hierarchy(987_654), Vec::<ErrorCategory>::new());
        assert!(matches!(
            map_error_code(987_654, ctx()),
            SzError::Unknown(_)
        ));
    }

    /// The categories this crate deliberately maps to an ancestor's variant, and that ancestor
    /// (`tests/data/error_categories_mapped_by_parent.yaml`).
    fn mapped_by_parent() -> HashMap<&'static str, &'static str> {
        include_str!("../tests/data/error_categories_mapped_by_parent.yaml")
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(|line| {
                let (category, mapped) = line.split_once(':').expect("`Category: Mapped`");
                (category.trim(), mapped.trim())
            })
            .collect()
    }

    /// Every category libSz lists has a variant of its own name, except those the data file
    /// maps to an ancestor's; those map exactly to the ancestor it names. A category in neither
    /// set (new in libSz, or a variant removed here) fails.
    #[test]
    fn every_libsz_category_has_its_own_variant_or_a_listed_parent_mapping() {
        let by_parent = mapped_by_parent();
        let listed: Vec<&str> = parents().keys().map(String::as_str).collect();
        assert!(listed.len() > 1, "libSz lists no error categories");
        for name in &listed {
            assert_eq!(chain(name).last(), Some(&ROOT), "{name}");
            let expected = match by_parent.get(name) {
                None => {
                    assert!(variant(name).is_some(), "{name} has no SzError variant");
                    *name
                }
                Some(mapped) => {
                    assert!(
                        variant(name).is_none(),
                        "{name} has a variant: drop its data entry"
                    );
                    let nearest = chain(name).into_iter().find(|c| variant(c).is_some());
                    assert_eq!(nearest, Some(*mapped), "{name}");
                    *mapped
                }
            };
            assert_produces(name, expected);
        }
        for name in by_parent.keys() {
            assert!(listed.contains(name), "{name} is not a libSz category");
        }
    }

    /// The error `name` maps to is the variant of `expected`: its own category comes first in its
    /// hierarchy (the root's variant is `Unknown`). Checks the error produced, not the name looked
    /// up: a name wired to another category's variant fails here.
    fn assert_produces(name: &str, expected: &str) {
        let produced = map_category(name, ctx());
        let own = produced.hierarchy().first().copied();
        let wanted = if expected == ROOT {
            Some(ErrorCategory::Unknown)
        } else {
            category_of(expected)
        };
        assert!(wanted.is_some(), "{expected} has no ErrorCategory");
        assert_eq!(own, wanted, "{name} produced {produced:?}");
    }

    /// A category this crate has no variant for maps to its nearest ancestor's.
    #[test]
    fn a_category_without_a_variant_maps_to_its_nearest_ancestor() {
        assert!(matches!(
            map_category("SzCloseTimedOutError", ctx()),
            SzError::Retryable(_)
        ));
        assert!(matches!(
            map_category("SzNoSuchCategoryError", ctx()),
            SzError::Unknown(_)
        ));
    }
}

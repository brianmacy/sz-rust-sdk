//! Shared test data for the v5 session tests (`tests/data/sessions.json`).

#![allow(dead_code)] // each test file uses its own part of this module

use serde_json::Value;
use std::path::{Path, PathBuf};
use sz_rust_sdk::prelude::*;

/// One record of the test data: its key and its JSON document.
pub struct TestRecord {
    pub data_source: String,
    pub record_id: String,
    pub json: String,
}

fn data_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data")
}

/// `tests/data/sessions.json`.
pub fn session_data() -> SzResult<Value> {
    let path = data_dir().join("sessions.json");
    let text = std::fs::read_to_string(&path)
        .map_err(|e| SzError::bad_input(format!("cannot read {}: {e}", path.display())))?;
    Ok(serde_json::from_str(&text)?)
}

/// A string field of `tests/data/sessions.json`.
pub fn scalar(key: &str) -> SzResult<String> {
    let data = session_data()?;
    match &data[key] {
        Value::String(s) => Ok(s.clone()),
        Value::Null => Err(SzError::bad_input(format!("sessions.json has no {key}"))),
        other => Ok(other.to_string()),
    }
}

/// The first `record_count` records of the records file.
pub fn records() -> SzResult<Vec<TestRecord>> {
    let data = session_data()?;
    let count = data["record_count"]
        .as_u64()
        .ok_or_else(|| SzError::bad_input("sessions.json: record_count"))? as usize;
    let path = data_dir().join(scalar("records_file")?);
    let text = std::fs::read_to_string(&path)
        .map_err(|e| SzError::bad_input(format!("cannot read {}: {e}", path.display())))?;
    let records = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .take(count)
        .map(to_record)
        .collect::<SzResult<Vec<_>>>()?;
    if records.len() != count {
        return Err(SzError::bad_input(format!(
            "{} has {} records, expected {count}",
            path.display(),
            records.len()
        )));
    }
    Ok(records)
}

/// The record held by the object field `key` of `tests/data/sessions.json`.
pub fn record(key: &str) -> SzResult<TestRecord> {
    to_record(&session_data()?[key].to_string())
}

fn to_record(line: &str) -> SzResult<TestRecord> {
    let doc: Value = serde_json::from_str(line)?;
    let field = |name: &str| {
        doc[name]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| SzError::bad_input(format!("record without {name}: {line}")))
    };
    Ok(TestRecord {
        data_source: field("DATA_SOURCE")?,
        record_id: field("RECORD_ID")?,
        json: line.to_string(),
    })
}

//! Avoided entities and required data sources in find_path, by entity ID and by record ID.
//!
//! Loads a small graph of disclosed relationships into a real engine:
//!
//! ```text
//! START ── SHORT ── END                  (every record in TEST)
//! START ── LONG1 ── LONG2 ── END         (LONG1 in FIND_PATH_ALT, the rest in TEST)
//! ```
//!
//! This file is its own test binary on purpose: `internal://` data outlives `destroy()` within a
//! process, so records in an extra data source would make later environments fail with SENZ0060.

use serial_test::serial;
use std::collections::HashSet;
use std::sync::Arc;
use sz_rust_sdk::helpers::ExampleEnvironment;
use sz_rust_sdk::prelude::*;

const MAIN: &str = "TEST";
const ALT: &str = "FIND_PATH_ALT";
const MAX_DEGREES: i64 = 5;

/// Data source, record ID, name, and the records it discloses a relationship to.
const RECORDS: [(&str, &str, &str, &[&str]); 5] = [
    (MAIN, "END", "Wolfgang Amsel", &[]),
    (MAIN, "SHORT", "Priya Chandrasekhar", &["END"]),
    (MAIN, "LONG2", "Tomasz Kowalczyk", &["END"]),
    (ALT, "LONG1", "Beatriz Figueroa", &["LONG2"]),
    (MAIN, "START", "Hiroshi Nakagawa", &["SHORT", "LONG1"]),
];

const SHORT_PATH: [&str; 3] = ["START", "SHORT", "END"];
const LONG_PATH: [&str; 4] = ["START", "LONG1", "LONG2", "END"];
const NO_PATH: [&str; 0] = [];

fn strict() -> SzFlags {
    SzFlags::FIND_PATH_DEFAULT_FLAGS | SzFlags::FIND_PATH_STRICT_AVOID
}

fn data_source_of(record_id: &str) -> &'static str {
    RECORDS
        .iter()
        .find(|record| record.1 == record_id)
        .map(|record| record.0)
        .expect("record is part of the test graph")
}

fn record_json(record_id: &str, name: &str, related: &[&str]) -> String {
    let mut features = vec![
        serde_json::json!({"NAME_FULL": name}),
        serde_json::json!({"REL_ANCHOR_DOMAIN": "FIND_PATH", "REL_ANCHOR_KEY": record_id}),
    ];
    features.extend(related.iter().map(|key| {
        serde_json::json!({
            "REL_POINTER_DOMAIN": "FIND_PATH",
            "REL_POINTER_KEY": key,
            "REL_POINTER_ROLE": "LINKED_TO"
        })
    }));
    serde_json::json!({ "FEATURES": features }).to_string()
}

struct Graph {
    env: Arc<SzEnvironmentCore>,
    engine: Box<dyn SzEngine>,
    /// Record ID and entity ID of every record.
    entities: Vec<(&'static str, EntityId)>,
}

impl Graph {
    fn load() -> SzResult<Self> {
        let env = ExampleEnvironment::initialize("sz-find-path-test")?;
        let manager = env.get_config_manager()?;
        let config = manager.create_config()?;
        config.register_data_source(ALT)?;
        let config_id = manager.set_default_config(&config.export()?, Some("find_path test"))?;
        env.reinitialize(config_id)?;

        let engine = env.get_engine()?;
        let mut entities = Vec::new();
        for (data_source, record_id, name, related) in RECORDS {
            let json = record_json(record_id, name, related);
            engine.add_record(data_source, record_id, &json, None)?;
        }
        for (data_source, record_id, ..) in RECORDS {
            let entity_ref = EntityRef::Record {
                data_source,
                record_id,
            };
            let entity: serde_json::Value =
                serde_json::from_str(&engine.get_entity(entity_ref, None)?)?;
            let id = entity["RESOLVED_ENTITY"]["ENTITY_ID"].as_i64();
            entities.push((record_id, id.expect("entity has an ID")));
        }
        let distinct: HashSet<EntityId> = entities.iter().map(|entity| entity.1).collect();
        assert_eq!(distinct.len(), RECORDS.len(), "records must not resolve");
        Ok(Self {
            env,
            engine,
            entities,
        })
    }

    fn entity_id(&self, record_id: &str) -> EntityId {
        let entity = self.entities.iter().find(|entity| entity.0 == record_id);
        entity.expect("record is part of the test graph").1
    }

    /// The record IDs along the first path of a find_path response; empty when there is none.
    fn nodes(&self, response: &str) -> SzResult<Vec<&'static str>> {
        let response: serde_json::Value = serde_json::from_str(response)?;
        let ids = response["ENTITY_PATHS"][0]["ENTITIES"].as_array();
        let ids = ids.expect("response has a path entry");
        Ok(ids
            .iter()
            .map(|id| {
                let node = self.entities.iter().find(|e| Some(e.1) == id.as_i64());
                node.expect("path stays in the test graph").0
            })
            .collect())
    }

    /// Finds START to END by entity ID, then by record ID.
    fn paths(
        &self,
        avoid: Option<&[&str]>,
        required: Option<&[&str]>,
        flags: Option<SzFlags>,
    ) -> SzResult<[Vec<&'static str>; 2]> {
        let required: Option<HashSet<String>> =
            required.map(|sources| sources.iter().map(|s| s.to_string()).collect());
        let avoid_ids: Option<HashSet<EntityId>> =
            avoid.map(|ids| ids.iter().map(|id| self.entity_id(id)).collect());
        let avoid_keys: Option<Vec<(&str, &str)>> =
            avoid.map(|ids| ids.iter().map(|id| (data_source_of(id), *id)).collect());

        let by_entity = self.engine.find_path_by_entity_id(
            self.entity_id("START"),
            self.entity_id("END"),
            MAX_DEGREES,
            avoid_ids.as_ref(),
            required.as_ref(),
            flags,
        )?;
        let by_record = self.engine.find_path_by_record_id(
            MAIN,
            "START",
            MAIN,
            "END",
            MAX_DEGREES,
            avoid_keys.as_deref(),
            required.as_ref(),
            flags,
        )?;
        Ok([self.nodes(&by_entity)?, self.nodes(&by_record)?])
    }

    fn cleanup(self) -> SzResult<()> {
        drop(self.engine);
        ExampleEnvironment::cleanup(self.env)
    }
}

#[test]
#[serial]
fn test_find_path_is_the_shortest_without_restrictions() -> SzResult<()> {
    let graph = Graph::load()?;
    let expected = [SHORT_PATH; 2];
    assert_eq!(graph.paths(None, None, None)?, expected);
    assert_eq!(graph.paths(Some(&[]), Some(&[]), None)?, expected);
    assert_eq!(graph.paths(Some(&[]), Some(&[]), Some(strict()))?, expected);
    graph.cleanup()
}

#[test]
#[serial]
fn test_find_path_goes_around_an_avoided_entity() -> SzResult<()> {
    let graph = Graph::load()?;
    assert_eq!(
        graph.paths(Some(&["SHORT"]), None, None)?,
        [LONG_PATH; 2],
        "preferred avoid"
    );
    assert_eq!(
        graph.paths(Some(&["SHORT"]), None, Some(strict()))?,
        [LONG_PATH; 2],
        "strict avoid"
    );
    graph.cleanup()
}

#[test]
#[serial]
fn test_find_path_uses_an_avoided_entity_only_when_not_strict() -> SzResult<()> {
    let graph = Graph::load()?;
    let every_way = Some(["SHORT", "LONG1"].as_slice());
    assert_eq!(
        graph.paths(every_way, None, None)?,
        [SHORT_PATH; 2],
        "preferred avoid"
    );
    assert_eq!(
        graph.paths(every_way, None, Some(strict()))?,
        [NO_PATH; 2],
        "strict avoid"
    );
    graph.cleanup()
}

#[test]
#[serial]
fn test_find_path_goes_through_a_required_data_source() -> SzResult<()> {
    let graph = Graph::load()?;
    assert_eq!(graph.paths(None, Some(&[ALT]), None)?, [LONG_PATH; 2]);
    graph.cleanup()
}

#[test]
#[serial]
fn test_find_path_applies_avoids_and_required_data_sources_together() -> SzResult<()> {
    let graph = Graph::load()?;
    // Either argument alone has a path; only both together have none.
    assert_eq!(
        graph.paths(Some(&["LONG2"]), Some(&[ALT]), Some(strict()))?,
        [NO_PATH; 2]
    );
    assert_eq!(
        graph.paths(Some(&["LONG2"]), None, Some(strict()))?,
        [SHORT_PATH; 2]
    );
    graph.cleanup()
}

#[test]
#[serial]
fn test_find_path_reports_an_unknown_required_data_source() -> SzResult<()> {
    let graph = Graph::load()?;
    let result = graph.paths(None, Some(&["NO_SUCH_SOURCE"]), None);
    assert!(
        matches!(result, Err(SzError::UnknownDataSource { .. })),
        "{result:?}"
    );
    graph.cleanup()
}

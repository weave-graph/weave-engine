//! Exercise the actual CLI with a pinned, restricted series and incident.
use serde_json::{json, Value};
use std::path::Path;
use std::process::Command;
use weave_contract::{Program, VERSION};
use weave_engine::{Engine, HostContext};
use weave_hardware::table::batch_from_value;
use weave_hardware::{import_batch, Target};

fn run(db: &Path, actor: &str, revision: &str, start: &str, end: &str) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_weave-hardware"))
        .args(["telemetry", "--db"])
        .arg(db)
        .args([
            "--actor",
            actor,
            "--graph",
            "fleet",
            "--unit",
            "A",
            "--revision",
            revision,
            "--start",
            start,
            "--end",
            end,
        ])
        .output()
        .unwrap();
    let response: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(output.status.success(), response["ok"]);
    response
}

#[test]
fn rejects_empty_and_inverted_ranges_before_opening_a_store() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("missing.db");
    for end in ["20", "19"] {
        let response = run(&path, "owner", "pin", "20", end);
        assert_eq!(response["error"]["code"], "E_INTERVAL");
    }
    assert_eq!(
        run(&path, "owner", "pin", "20", "21")["error"]["code"],
        "E_INPUT"
    );
    assert!(!path.exists());
}

#[test]
fn matches_series_mount_and_derived_incident_at_the_pinned_revision() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fleet.db");
    let mut engine = Engine::open(&path).unwrap();
    let host = HostContext::new("owner", ["fleet".to_owned()]);
    let rows = batch_from_value(json!({"tables": {
        "models": [{"model_id": "M", "name": "M"}],
        "units": [{"serial": "A", "model_id": "M", "commissioned_at": 0}],
        "sensors": [{"sensor_id": "X", "kind": "vibration"}],
        "sensor_mounts": [{"mount_id": "M1", "sensor_id": "X", "serial": "A",
                           "valid_from": 5, "valid_to": 20}],
        "series": [{"series_ref_id": "R", "sensor_id": "X", "series_id": "X",
                    "store_uri": "fixture://not-opened", "start": 10, "end": 25,
                    "digest": "sha256:fixture", "readers": ["owner"]}],
        "incidents": [{"incident_id": "manual", "severity": "medium", "title": "Report",
                       "serial": "A", "opened_at": 12}]
    }}))
    .unwrap();
    let pin = import_batch(&mut engine, &host, &Target::new("fleet"), &rows)
        .unwrap()
        .head
        .unwrap();
    let origin = json!({"graph_id": "fleet", "revision": pin, "assertion_id": "series:R"});
    // Open affected edge, but the incident itself closed at 15.
    let write: Program = serde_json::from_value(json!({"version": VERSION, "commands": [{
        "op": "write", "graph_id": "fleet", "expected_head": pin, "changes": [
            {"change": "assert", "fact": {
                "kind": "node", "type_id": "hw.Incident", "entity_id": "incident:E",
                "space_id": "hw", "id": "incident:E", "derived_from": [origin],
                "properties": {"title": "Over limit", "severity": "high"},
                "valid_time": {"start": 10, "end": 15}, "readers": ["owner"]}},
            {"change": "assert", "fact": {
                "kind": "edge", "type_id": "hw:affected", "predicate": "hw:affected",
                "id": "affected:E", "from": "incident:E", "to": "unit:A",
                "valid_time": {"start": 10}, "derived_from": [origin], "readers": ["owner"]}}
        ]
    }]}))
    .unwrap();
    engine.execute(&write, &host).unwrap();
    let head = engine.head("fleet", "main").unwrap().unwrap();
    drop(engine);
    let read = |actor, revision, start, end| {
        let response = run(&path, actor, revision, start, end);
        assert_eq!(response["result"]["coverage"], "complete", "{response}");
        response["result"].clone()
    };
    let empty = json!({"coverage": "complete", "series": [], "derived_incidents": {}});
    assert_eq!(read("analyst", &head, "0", "30"), empty);
    assert_eq!(read("owner", &head, "5", "10"), empty);
    assert_eq!(read("owner", &head, "20", "25"), empty);
    let before = read("owner", &pin, "11", "15");
    assert_eq!(before["derived_incidents"], json!({}));
    assert_eq!(before["series"][0]["id"], "series:R");
    assert_eq!(before["series"][0]["series"]["end"], 25);
    assert_eq!(read("owner", &head, "15", "20"), before);
    let during = read("owner", &head, "14", "16");
    assert_eq!(
        during["derived_incidents"]["affected:E"]["derived_from"],
        json!([origin])
    );
    assert_eq!(during["derived_incidents"].as_object().unwrap().len(), 1);
}

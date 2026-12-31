//! C2 (#6): use the existing committed A5 export and actual engine store.
#![cfg(feature = "ingestion-connectors-experiment")]

use serde_json::{json, Value};
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use weave_contract::{Program, QueryPlan, QueryResult, VERSION};
use weave_engine::{Engine, HostContext, ManualClock};
use weave_hardware::connector::{
    ingest, IngestOutcome, IngestionAdapter, SourceBinding, UpdateJsonl, MAX_RECORD_BYTES,
};
use weave_hardware::import::{read_csv_dir, read_updates};
use weave_hardware::{import_batch, Target, Update};

const BINDING: SourceBinding<'static> = SourceBinding {
    stream: "fleet-export",
    source: "fixture-2026-v1",
};
const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/fleet-small");

fn target() -> Target {
    Target::new("fleet")
}
fn writer() -> HostContext {
    HostContext::new("etl-importer", ["fleet".into()])
}
fn base(e: &mut Engine) {
    let batch = read_csv_dir(&Path::new(FIXTURE).join("base"), None).unwrap();
    import_batch(e, &writer(), &target(), &batch).unwrap();
}
fn updates() -> Vec<Update> {
    read_updates(&std::fs::read_to_string(Path::new(FIXTURE).join("updates.jsonl")).unwrap())
        .unwrap()
}
fn apply(e: &mut Engine, update: &Update) -> weave_hardware::Result<IngestOutcome> {
    ingest(
        e,
        &writer(),
        &target(),
        BINDING,
        &UpdateJsonl,
        update.to_line().as_bytes(),
    )
}
fn query(e: &Engine, who: &str, predicate: Option<&str>) -> QueryResult {
    e.query(
        &QueryPlan {
            graph_id: "fleet".into(),
            revision: None,
            branch_id: "main".into(),
            predicate: predicate.map(str::to_string),
            from: None,
            to: None,
            valid_at: None,
            include_metadata: false,
            max_depth: 8,
        },
        &HostContext::new(who, []),
    )
    .unwrap()
}

fn evaluate(e: &mut Engine, expression: Value) -> QueryResult {
    let program: Program = serde_json::from_value(json!({"version": VERSION,
        "commands":[{"op":"evaluate","value":expression}]}))
    .unwrap();
    let result = e
        .execute(&program, &HostContext::new("fleet-admin", []))
        .unwrap();
    match result.into_iter().next().unwrap() {
        weave_contract::CommandResult::Queried { result } => *result,
        other => panic!("{other:?}"),
    }
}

// Compare ordinary readers' complete result, including provenance,
// coverage and diagnostics. Only normalize content-derived revision IDs (as
// in the A3 paired tests); no filtering of receipt metadata or hidden IDs.
fn normal(result: QueryResult) -> Value {
    fn scrub(value: &mut Value) {
        match value {
            Value::String(s) if s.starts_with("fact:sha256:") || s.starts_with("sha256:") => {
                *s = "REV".into()
            }
            Value::Array(values) => {
                values.iter_mut().for_each(scrub);
                // Result origins can sort differently across revision digests.
                values.sort_by_key(Value::to_string);
            }
            Value::Object(object) => object.values_mut().for_each(scrub),
            _ => {}
        }
    }
    let mut value = serde_json::to_value(result).unwrap();
    scrub(&mut value);
    value
}

#[test]
fn all_24_existing_updates_replay_after_restart_without_undoing_later_corrections() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.db");
    let clock = Arc::new(ManualClock::new(1));
    let mut e = Engine::open_with_clock(&path, clock.clone()).unwrap();
    let mut control = Engine::memory_with_clock(clock.clone()).unwrap();
    base(&mut e);
    base(&mut control);
    let records = updates();
    assert_eq!(records.len(), 24);
    for update in &records {
        clock.set(update.seq as i64 + 1);
        let from = e.head("fleet", "main").unwrap().unwrap();
        let control_from = control.head("fleet", "main").unwrap().unwrap();
        assert_eq!(
            apply(&mut e, update).unwrap(),
            IngestOutcome::Committed { seq: update.seq }
        );
        import_batch(&mut control, &writer(), &target(), &update.batch).unwrap();
        assert_eq!(
            normal(query(&e, "fleet-admin", Some("hw:runs"))),
            normal(query(&control, "fleet-admin", Some("hw:runs"))),
            "seq {}",
            update.seq
        );
        let plan = |rev: String| json!({"kind":"changes","graph_id":"fleet","from":{"kind":"cursor","revision":rev}});
        assert_eq!(
            normal(evaluate(&mut e, plan(from))),
            normal(evaluate(&mut control, plan(control_from))),
            "A3 delta seq {}",
            update.seq
        );
    }
    assert_eq!(
        normal(query(&e, "fleet-admin", None)),
        normal(query(&control, "fleet-admin", None))
    );
    let expression = json!({"kind":"query","query":{"graph_id":"fleet"}});
    assert_eq!(
        normal(evaluate(&mut e, expression.clone())),
        normal(evaluate(&mut control, expression))
    );
    let head = e.head("fleet", "main").unwrap();
    let events = e.event_count().unwrap();
    let before = normal(query(&e, "fleet-admin", None));
    assert_eq!(
        query(&e, "etl-importer", Some("hw:header-only"))
            .graph
            .attachments
            .iter()
            .filter(|a| a.id.starts_with("hw:connector:v1:"))
            .count(),
        25
    );
    drop(e);
    clock.set(100);
    let mut e = Engine::open_with_clock(&path, clock).unwrap();
    // Replay the *whole history*, including records that were subsequently
    // corrected. Existing import_batch alone is not safe for this.
    for update in &records {
        assert_eq!(
            apply(&mut e, update).unwrap(),
            IngestOutcome::Duplicate { seq: update.seq }
        );
    }
    assert_eq!(e.head("fleet", "main").unwrap(), head);
    assert_eq!(e.event_count().unwrap(), events);
    assert_eq!(normal(query(&e, "fleet-admin", None)), before);
}

#[test]
fn gaps_conflicts_wrong_writer_invalid_payload_and_failed_write_never_acknowledge() {
    let mut e = Engine::memory().unwrap();
    base(&mut e);
    let records = updates();
    let head = e.head("fleet", "main").unwrap();
    let count = e.event_count().unwrap();
    assert_eq!(
        apply(&mut e, &records[1]).unwrap_err().code,
        "E_CONNECTOR_ORDER"
    );
    let mut bad = records[0].clone();
    // Cause a real engine constraint failure after successful decoding/mapping.
    bad.batch.tables.get_mut("maintenance").unwrap()[0].insert("serial".into(), "UNKNOWN".into());
    assert!(apply(&mut e, &bad).is_err());
    assert!(query(&e, "etl-importer", Some("hw:header-only"))
        .graph
        .attachments
        .iter()
        .all(|a| !a.id.starts_with("hw:connector:v1:")));
    assert_eq!(e.head("fleet", "main").unwrap(), head);
    assert_eq!(e.event_count().unwrap(), count);
    assert_eq!(
        apply(&mut e, &records[0]).unwrap(),
        IngestOutcome::Committed { seq: 1 }
    );
    let head = e.head("fleet", "main").unwrap();
    let count = e.event_count().unwrap();
    let mut changed = records[0].clone();
    changed.batch.source = Some("different-source".into());
    assert_eq!(
        apply(&mut e, &changed).unwrap_err().code,
        "E_CONNECTOR_CONFLICT"
    );
    struct OtherFormat;
    impl IngestionAdapter for OtherFormat {
        fn format_id(&self) -> &str {
            "other-format"
        }
        fn decode(&self, bytes: &[u8]) -> weave_hardware::Result<Update> {
            UpdateJsonl.decode(bytes)
        }
    }
    assert_eq!(
        ingest(
            &mut e,
            &writer(),
            &target(),
            BINDING,
            &OtherFormat,
            records[0].to_line().as_bytes()
        )
        .unwrap_err()
        .code,
        "E_CONNECTOR_STATE"
    );
    for record in &records[..2] {
        assert_eq!(
            ingest(
                &mut e,
                &writer(),
                &target(),
                SourceBinding {
                    stream: BINDING.stream,
                    source: "different-export"
                },
                &UpdateJsonl,
                record.to_line().as_bytes()
            )
            .unwrap_err()
            .code,
            "E_CONNECTOR_STATE"
        );
    }
    let wrong = HostContext::new("other-writer", ["fleet".into()]);
    assert!(ingest(
        &mut e,
        &wrong,
        &target(),
        BINDING,
        &UpdateJsonl,
        records[0].to_line().as_bytes()
    )
    .is_err());
    assert!(ingest(
        &mut e,
        &wrong,
        &target(),
        BINDING,
        &UpdateJsonl,
        records[1].to_line().as_bytes()
    )
    .is_err());
    assert_eq!(
        ingest(
            &mut e,
            &writer(),
            &target(),
            BINDING,
            &UpdateJsonl,
            &vec![b'x'; MAX_RECORD_BYTES + 1]
        )
        .unwrap_err()
        .code,
        "E_BUDGET"
    );
    assert_eq!(e.head("fleet", "main").unwrap(), head);
    assert_eq!(e.event_count().unwrap(), count);
    assert_eq!(
        apply(&mut e, &records[1]).unwrap(),
        IngestOutcome::Committed { seq: 2 }
    );
}

#[test]
fn altered_checkpoint_fails_closed_even_when_duplicate_receipt_matches() {
    let mut e = Engine::memory().unwrap();
    base(&mut e);
    let records = updates();
    apply(&mut e, &records[0]).unwrap();
    let header = query(&e, "etl-importer", Some("hw:header-only"));
    let checkpoint = header
        .graph
        .attachments
        .iter()
        .find(|a| a.id.ends_with(":checkpoint"))
        .unwrap();
    let p:Program=serde_json::from_value(json!({"version":VERSION,"commands":[{
        "op":"write","graph_id":"fleet","changes":[{"change":"retract","target":{"kind":"attachment","id":checkpoint.id}}]
    }]})).unwrap();
    e.execute(&p, &writer()).unwrap();
    let head = e.head("fleet", "main").unwrap();
    assert_eq!(
        apply(&mut e, &records[0]).unwrap_err().code,
        "E_CONNECTOR_STATE"
    );
    assert_eq!(
        apply(&mut e, &records[1]).unwrap_err().code,
        "E_CONNECTOR_STATE"
    );
    assert_eq!(e.head("fleet", "main").unwrap(), head);
}

#[test]
fn child_process_death_before_write_and_after_commit_before_source_ack() {
    const CHILD: &str = "WEAVE_C2_CONNECTOR_CHILD";
    if let Some(path) = std::env::var_os(CHILD) {
        use std::sync::atomic::{AtomicU64, Ordering};
        struct CrashClock {
            calls: AtomicU64,
            crash_at: AtomicU64,
        }
        impl weave_engine::TrustedClock for CrashClock {
            fn unix_millis(&self) -> weave_engine::Result<i64> {
                let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
                if call == self.crash_at.load(Ordering::SeqCst) {
                    // The armed second operation sample occurs after execute's
                    // BEGIN and writer reservation, before the graph write.
                    std::process::exit(41);
                }
                Ok(2)
            }
        }
        let clock = Arc::new(CrashClock {
            calls: AtomicU64::new(0),
            crash_at: AtomicU64::new(0),
        });
        let mut e = Engine::open_with_clock(path, clock.clone()).unwrap();
        let start = clock.calls.load(Ordering::SeqCst);
        let event = updates().remove(0);
        if std::env::var("WEAVE_C2_CONNECTOR_STAGE").unwrap() == "before" {
            clock.crash_at.store(start + 2, Ordering::SeqCst);
            apply(&mut e, &event).unwrap();
            panic!("crash not reached");
        }
        assert_eq!(
            apply(&mut e, &event).unwrap(),
            IngestOutcome::Committed { seq: 1 }
        );
        // A read-snapshot sample followed by the write-transaction sample.
        assert_eq!(clock.calls.load(Ordering::SeqCst), start + 2);
        std::process::exit(42);
    }
    for (stage, code) in [("before", 41), ("after", 42)] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.db");
        let mut e = Engine::open_with_clock(&path, Arc::new(ManualClock::new(1))).unwrap();
        base(&mut e);
        let count = e.event_count().unwrap();
        drop(e);
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "child_process_death_before_write_and_after_commit_before_source_ack",
            ])
            .env(CHILD, &path)
            .env("WEAVE_C2_CONNECTOR_STAGE", stage)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(code));
        let clock = Arc::new(ManualClock::new(3));
        let mut e = Engine::open_with_clock(&path, clock.clone()).unwrap();
        assert_eq!(
            e.event_count().unwrap(),
            count + u64::from(stage == "after")
        );
        let records = updates();
        assert_eq!(
            apply(&mut e, &records[0]).unwrap(),
            if stage == "after" {
                IngestOutcome::Duplicate { seq: 1 }
            } else {
                IngestOutcome::Committed { seq: 1 }
            }
        );
        clock.set(4);
        assert_eq!(
            apply(&mut e, &records[1]).unwrap(),
            IngestOutcome::Committed { seq: 2 }
        );
        let head = e.head("fleet", "main").unwrap();
        let count = e.event_count().unwrap();
        assert_eq!(
            apply(&mut e, &records[0]).unwrap(),
            IngestOutcome::Duplicate { seq: 1 }
        );
        assert_eq!(e.head("fleet", "main").unwrap(), head);
        assert_eq!(e.event_count().unwrap(), count);
    }
}

#[test]
fn replacing_checkpoint_content_or_an_earlier_receipt_is_not_a_valid_resume() {
    for replace_checkpoint in [true, false] {
        let clock = Arc::new(ManualClock::new(1));
        let mut e = Engine::memory_with_clock(clock.clone()).unwrap();
        base(&mut e);
        let records = updates();
        clock.set(2);
        apply(&mut e, &records[0]).unwrap();
        clock.set(3);
        apply(&mut e, &records[1]).unwrap();
        let header = query(&e, "etl-importer", Some("hw:header-only"));
        let suffix = if replace_checkpoint {
            ":checkpoint"
        } else {
            ":receipt:1"
        };
        let attachment = header
            .graph
            .attachments
            .iter()
            .find(|a| a.id.ends_with(suffix))
            .unwrap();
        let id = &attachment.id;
        let mut value = serde_json::to_value(&attachment.value).unwrap();
        let changes = if replace_checkpoint {
            // Even replacing a deleted checkpoint with identical content has
            // the wrong engine-recorded time relative to its final receipt.
            json!([{"op":"write","graph_id":"fleet","changes":[{"change":"retract","target":{"kind":"attachment","id":id}}]}])
        } else {
            value["value"]["digest"] = json!("a".repeat(64));
            json!([])
        };
        let mut commands = changes.as_array().unwrap().clone();
        commands.push(json!({"op":"write","graph_id":"fleet","changes":[{
            "change":if replace_checkpoint {"assert"} else {"correct"},
            "fact":{"kind":"attachment","id":id,"host":{"kind":"graph"},"key":attachment.key,"value":value,
                "valid_time":{"start":0},"readers":["etl-importer"]}
        }]}));
        let p: Program =
            serde_json::from_value(json!({"version":VERSION,"commands":commands})).unwrap();
        clock.set(4);
        e.execute(&p, &writer()).unwrap();
        let count = e.event_count().unwrap();
        assert_eq!(
            apply(&mut e, &records[1]).unwrap_err().code,
            "E_CONNECTOR_STATE"
        );
        assert_eq!(
            apply(&mut e, &records[2]).unwrap_err().code,
            "E_CONNECTOR_STATE"
        );
        assert_eq!(e.event_count().unwrap(), count);
    }
}

#[test]
fn duplicate_acknowledgment_rechecks_registry_write_authority() {
    let clock = Arc::new(ManualClock::new(1));
    let mut e = Engine::memory_with_clock(clock.clone()).unwrap();
    let admin = HostContext::new("root", []);
    e.enable_registry(&admin).unwrap();
    let reg = |e: &Engine, changes: Value| {
        let changes: Vec<_> = serde_json::from_value(changes).unwrap();
        e.apply_registry(&changes, &admin).unwrap();
    };
    reg(
        &e,
        json!([
            {"change":"add_principal","kind":"user","id":"etl-importer"},
            {"change":"add_principal","kind":"user","id":"fleet-admin"},
            {"change":"grant","graph_id":"fleet","subject":"etl-importer","permission":"write"},
            {"change":"grant","graph_id":"fleet","subject":"fleet-admin","permission":"read"}
        ]),
    );
    // Existing A5 fixture rows carry their original readers; no connector
    // changes registry authority or adds domain read grants.
    base(&mut e);
    let records = updates();
    apply(&mut e, &records[0]).unwrap();
    assert!(query(&e, "fleet-admin", None)
        .graph
        .attachments
        .iter()
        .all(|a| !a.id.starts_with("hw:connector:v1:")));
    clock.set(2);
    reg(
        &e,
        json!([{"change":"grant","graph_id":"fleet","subject":"etl-importer","permission":"read"}]),
    );
    let before = e.head("fleet", "main").unwrap();
    let count = e.event_count().unwrap();
    assert!(apply(&mut e, &records[0]).is_err()); // Read alone cannot acknowledge.
    assert!(apply(&mut e, &records[1]).is_err());
    reg(
        &e,
        json!([{"change":"revoke","graph_id":"fleet","subject":"etl-importer"}]),
    );
    assert!(apply(&mut e, &records[0]).is_err());
    assert_eq!(e.head("fleet", "main").unwrap(), before);
    // Registry changes themselves emit events; count only the domain head.
    assert!(e.event_count().unwrap() >= count);
    reg(
        &e,
        json!([{"change":"grant","graph_id":"fleet","subject":"etl-importer","permission":"write"}]),
    );
    assert_eq!(
        apply(&mut e, &records[0]).unwrap(),
        IngestOutcome::Duplicate { seq: 1 }
    );
    assert_eq!(
        apply(&mut e, &records[1]).unwrap(),
        IngestOutcome::Committed { seq: 2 }
    );
}

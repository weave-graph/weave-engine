//! C2 (#6): exercise the real outbox, lease and A3 paths, not a model.
#![cfg(feature = "change-subscriptions-experiment")]

use serde_json::{json, Value};
use std::io::Write;
use std::process::Command;
use std::sync::Arc;
use weave_contract::traversal::{ChangeEntry, ChangeKind};
use weave_contract::{Program, VERSION};
use weave_engine::{Engine, Error, HostContext, ManualClock, SubscriptionScope};

fn reader(who: &str) -> HostContext {
    HostContext::new(who, [])
}

fn scope() -> SubscriptionScope {
    SubscriptionScope {
        graph_id: "g".into(),
        branch_id: "main".into(),
    }
}

fn subscribe(e: &Engine, who: &str) {
    let host = reader(who);
    e.install_change_subscription(who, scope(), &host).unwrap();
    e.set_adapter_state_for(who, "running", &host).unwrap();
}

fn run(e: &mut Engine, commands: Value) -> weave_engine::Result<()> {
    let program: Program =
        serde_json::from_value(json!({"version": VERSION, "commands": commands})).unwrap();
    e.execute(
        &program,
        &HostContext::new("root", ["g".into(), "src".into()]),
    )
    .map(|_| ())
}

fn node(id: &str, readers: &[&str]) -> Value {
    json!({"kind": "node", "id": id, "entity_id": id, "space_id": "s", "readers": readers})
}

fn insert(e: &mut Engine, facts: Vec<Value>) {
    let changes: Vec<_> = facts
        .into_iter()
        .map(|fact| json!({"change":"assert", "fact":fact}))
        .collect();
    run(
        e,
        json!([{"op":"write", "graph_id":"g", "changes":changes}]),
    )
    .unwrap();
}

fn collect(e: &mut Engine, who: &str, calls: usize) -> Vec<Vec<ChangeEntry>> {
    let mut batches = vec![];
    for _ in 0..calls {
        e.push_changes_for(who, &reader(who), |entries| {
            assert!(!entries.is_empty());
            batches.push(entries.to_vec());
            Ok(())
        })
        .unwrap();
    }
    batches
}

fn history(private: bool) -> (Vec<Vec<ChangeEntry>>, Vec<Vec<ChangeEntry>>) {
    let mut e = Engine::memory_with_clock(Arc::new(ManualClock::new(0))).unwrap();
    subscribe(&e, "alice");
    subscribe(&e, "bob");
    let mut facts = vec![node("shared", &[])];
    if private {
        facts.push(node("only-bob", &["bob"]));
    }
    insert(&mut e, facts);
    if private {
        insert(&mut e, vec![node("private-commit", &["bob"])]);
    }
    run(
        &mut e,
        json!([{"op":"write","graph_id":"g","branch_id":"side","changes":[
            {"change":"assert","fact":node("other-branch", &[])}
        ]}]),
    )
    .unwrap();
    let mut corrected = node("shared", &[]);
    corrected["properties"] = json!({"reading": 7});
    run(
        &mut e,
        json!([{"op":"write","graph_id":"g","changes":[
            {"change":"correct","fact":corrected}
        ]}]),
    )
    .unwrap();
    run(
        &mut e,
        json!([{"op":"write","graph_id":"g","changes":[
            {"change":"retract","target":{"kind":"node","id":"shared"}}
        ]}]),
    )
    .unwrap();
    // The branch head no longer contains the first fact. Coalescing to
    // head would silently lose its assertion, correction and retraction.
    assert_eq!(
        e.push_changes_for("alice", &reader("bob"), |_| panic!())
            .unwrap_err()
            .code,
        "E_HOST_AUTH"
    );
    assert_eq!(
        e.poll_adapter_for("alice", &reader("alice"))
            .unwrap_err()
            .code,
        "E_ADAPTER_BOUND"
    );
    (collect(&mut e, "alice", 7), collect(&mut e, "bob", 7))
}

#[test]
fn paired_hidden_writes_preserve_every_visible_batch_without_normalization() {
    let (a, b) = history(true);
    let (control, _) = history(false);
    assert_eq!(a, control);
    assert_eq!(a.len(), 3);
    assert_eq!(a[0][0].change, ChangeKind::Asserted);
    assert_eq!(a[1][0].change, ChangeKind::Corrected);
    assert_eq!(a[2][0].change, ChangeKind::Retracted);
    assert!(a
        .iter()
        .all(|batch| batch.len() == 1 && batch[0].id == "shared"));
    assert_eq!(b.len(), 4);
    assert_eq!(b[0].len(), 2);
    assert_eq!(b[0][0].id, "only-bob");
    assert_eq!(b[1][0].id, "private-commit");
}

fn reg(e: &Engine, changes: Value) {
    let changes: Vec<_> = serde_json::from_value(changes).unwrap();
    e.apply_registry(&changes, &reader("root")).unwrap();
}

#[test]
fn permission_changes_during_interruption_do_not_replay_stale_payloads_or_skip_visible_facts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.db");
    let clock = Arc::new(ManualClock::new(10));
    let mut e = Engine::open_with_clock(&path, clock.clone()).unwrap();
    e.enable_registry(&reader("root")).unwrap();
    reg(
        &e,
        json!([
            {"change":"add_principal","id":"alice","kind":"user"},
            {"change":"add_principal","id":"team","kind":"group"},
            {"change":"add_member","group":"team","member":"alice"},
            {"change":"grant","graph_id":"g","subject":"alice","permission":"read"}
        ]),
    );
    subscribe(&e, "alice");
    let mut team = node("team-only", &[]);
    team["reader_groups"] = json!(["team"]);
    insert(&mut e, vec![node("public", &[]), team]);
    let alice = reader("alice");
    let failed = e
        .push_changes_for("alice", &alice, |entries| {
            assert_eq!(entries.len(), 2);
            Err(Error {
                code: "E_SINK".into(),
                message: "interrupted".into(),
            })
        })
        .unwrap_err();
    assert_eq!(failed.code, "E_SINK");
    reg(
        &e,
        json!([
            {"change":"remove_member","group":"team","member":"alice"},
            {"change":"revoke","graph_id":"g","subject":"alice"}
        ]),
    );
    drop(e);
    clock.set(30_011);
    let mut e = Engine::open_with_clock(&path, clock).unwrap();
    assert_eq!(
        e.push_changes_for("alice", &alice, |_| panic!())
            .unwrap_err()
            .code,
        "E_UNAVAILABLE"
    );
    reg(
        &e,
        json!([{"change":"grant","graph_id":"g","subject":"alice","permission":"read"}]),
    );
    let batches = collect(&mut e, "alice", 3);
    assert_eq!(batches.len(), 1);
    assert_eq!(batches[0].len(), 1);
    assert_eq!(batches[0][0].id, "public");
}

#[test]
fn crash_matrix_no_lost_or_ghost_commits() {
    // Re-enter this test in an isolated child. process::exit does not unwind
    // the SQLite transaction or drop the open Engine.
    const CHILD: &str = "WEAVE_C2_CRASH_FIXTURE";
    if let Some(dir) = std::env::var_os(CHILD) {
        let dir = std::path::PathBuf::from(dir);
        let stage = std::env::var("WEAVE_C2_STAGE").unwrap();
        let mut e =
            Engine::open_with_clock(dir.join("store.db"), Arc::new(ManualClock::new(1))).unwrap();
        e.push_changes_for("alice", &reader("alice"), |entries| {
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].id, "one");
            if stage == "leased" {
                std::process::exit(41);
            }
            let mut receipt = std::fs::File::create(dir.join("receipt")).unwrap();
            receipt.write_all(entries[0].id.as_bytes()).unwrap();
            receipt.sync_all().unwrap();
            if stage == "accepted" {
                std::process::exit(42);
            }
            Ok(())
        })
        .unwrap();
        std::process::exit(43);
    }
    for (stage, code) in [("leased", 41), ("accepted", 42), ("acknowledged", 43)] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.db");
        let clock = Arc::new(ManualClock::new(0));
        let mut e = Engine::open_with_clock(&path, clock.clone()).unwrap();
        subscribe(&e, "alice");
        // Fail command two so command one's staged graph and event roll back.
        let ghost = run(&mut e, json!([
            {"op":"write","graph_id":"g","changes":[{"change":"assert","fact":node("ghost",&[])}]},
            {"op":"write","graph_id":"denied","changes":[{"change":"assert","fact":node("x",&[])}]}
        ])).unwrap_err();
        assert_eq!(ghost.code, "E_FORBIDDEN");
        assert!(e.head("g", "main").unwrap().is_none());
        insert(&mut e, vec![node("one", &[])]);
        drop(e);
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "crash_matrix_no_lost_or_ghost_commits"])
            .env(CHILD, dir.path())
            .env("WEAVE_C2_STAGE", stage)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(code));
        let receipt = std::fs::read_to_string(dir.path().join("receipt")).ok();
        assert_eq!(receipt.as_deref(), (stage != "leased").then_some("one"));
        clock.set(2);
        let mut e = Engine::open_with_clock(&path, clock.clone()).unwrap();
        subscribe(&e, "alice");
        assert!(collect(&mut e, "alice", 1).is_empty());
        insert(&mut e, vec![node("two", &[])]);
        clock.set(30_002);
        let batches = collect(&mut e, "alice", 5);
        let ids: Vec<_> = batches
            .iter()
            .flatten()
            .map(|entry| entry.id.as_str())
            .collect();
        if stage == "acknowledged" {
            assert_eq!(ids, ["two"]);
        } else {
            assert_eq!(ids, ["one", "two"]);
        }
        drop(e);
        let mut reopened = Engine::open_with_clock(path, clock).unwrap();
        assert!(collect(&mut reopened, "alice", 3).is_empty());
    }
}

#[test]
fn an_expired_delegation_between_lease_and_handoff_blocks_the_callback() {
    use std::sync::atomic::{AtomicI64, Ordering};
    struct Clock(AtomicI64);
    impl weave_engine::TrustedClock for Clock {
        fn unix_millis(&self) -> weave_engine::Result<i64> {
            Ok(self.0.fetch_add(1, Ordering::SeqCst))
        }
    }
    let clock = Arc::new(Clock(AtomicI64::new(0)));
    let mut e = Engine::memory_with_clock(clock.clone()).unwrap();
    e.enable_registry(&reader("root")).unwrap();
    reg(
        &e,
        json!([
            {"change":"add_principal","id":"alice","kind":"user"},
            {"change":"grant","graph_id":"g","subject":"alice","permission":"read"}
        ]),
    );
    let grant: Vec<_> = serde_json::from_value(json!([{
        "change":"add_agent","id":"agent","owner":"alice",
        "delegation":{"scopes":[{"graph_id":"g","permission":"read"}],"expires_at_ms":1000}
    }]))
    .unwrap();
    e.apply_registry(&grant, &reader("alice")).unwrap();
    subscribe(&e, "agent");
    insert(&mut e, vec![node("public", &[])]);
    clock.0.store(999, Ordering::SeqCst);
    assert_eq!(
        e.push_changes_for("agent", &reader("agent"), |_| panic!())
            .unwrap_err()
            .code,
        "E_UNAVAILABLE"
    );
    assert_eq!(clock.0.load(Ordering::SeqCst), 1001);
}

#[test]
fn a_partial_a3_change_set_never_acknowledges_the_visible_subset() {
    let clock = Arc::new(ManualClock::new(1));
    let mut e = Engine::memory_with_clock(clock.clone()).unwrap();
    subscribe(&e, "alice");
    subscribe(&e, "bob");
    run(&mut e, json!([{"op":"commit","graph_id":"src","data":{
        "nodes":[{"id":"x","entity_id":"x","space_id":"s","readers":["bob"]}],
        "edges":[{"id":"secret","predicate":"p","from":"x","to":"x","valid_time":{"start":0},"readers":["bob"]}]
    }}])).unwrap();
    let src = e.head("src", "main").unwrap().unwrap();
    insert(
        &mut e,
        vec![
            node("a", &[]),
            json!({
                "kind":"edge","id":"derived","predicate":"p","from":"a","to":"a","valid_time":{"start":0},
                "derived_from":[{"graph_id":"src","revision":src,"assertion_id":"secret"}]
            }),
        ],
    );
    insert(&mut e, vec![node("later", &[])]);
    for t in [10, 30_011] {
        clock.set(t);
        assert_eq!(
            e.push_changes_for("alice", &reader("alice"), |_| panic!())
                .unwrap_err()
                .code,
            "E_UNAVAILABLE"
        );
    }
    let bob = collect(&mut e, "bob", 3);
    assert_eq!(bob.len(), 2);
    assert_eq!(bob[0].len(), 2);
    assert_eq!(bob[1][0].id, "later");
}

#[test]
fn exhausted_retry_budget_requires_explicit_replay_without_losing_order() {
    let clock = Arc::new(ManualClock::new(0));
    let mut e = Engine::memory_with_clock(clock.clone()).unwrap();
    subscribe(&e, "alice");
    insert(&mut e, vec![node("first", &[])]);
    insert(&mut e, vec![node("second", &[])]);
    for attempt in 0..20 {
        clock.set(30_001 * attempt);
        assert_eq!(
            e.push_changes_for("alice", &reader("alice"), |entries| {
                assert_eq!(entries[0].id, "first");
                Err(Error {
                    code: "E_SINK".into(),
                    message: "unavailable".into(),
                })
            })
            .unwrap_err()
            .code,
            "E_SINK"
        );
    }
    clock.set(30_001 * 20);
    for _ in 0..2 {
        assert_eq!(
            e.push_changes_for("alice", &reader("alice"), |_| panic!())
                .unwrap_err()
                .code,
            "E_DEAD_LETTER"
        );
    }
    e.replay_handler_dead_letter("alice").unwrap();
    let batches = collect(&mut e, "alice", 3);
    assert_eq!(batches.len(), 2);
    assert_eq!(batches[0][0].id, "first");
    assert_eq!(batches[1][0].id, "second");
}

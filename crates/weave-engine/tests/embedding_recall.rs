//! C5 (#43) recall@10 calibration, not an engine ANN mode. The unscoped
//! A4 ranking is the oracle. The lossy control probes sign buckets encoded
//! as fixture edges; A4 ranks within that candidate set, still exactly.
//! See docs/benchmarks/README.md for the workload, bounds and limitations.
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::Arc;
use weave_contract::embedding::{EmbeddingMetric, Exactness, Neighbor};
use weave_contract::{CommandResult, Coverage, Program, QueryResult, VERSION};
use weave_engine::{Engine, HostContext, ManualClock};

const K: usize = 10;
const DIMS: usize = 16;
const BATCH: usize = 1_000;
const DATA_SEED: u64 = 42;
const QUERY_SEED: u64 = 983;

type Vector = [f32; DIMS];

fn vector(seed: &mut u64) -> Vector {
    std::array::from_fn(|_| {
        *seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((*seed >> 40) as f32 / (1u64 << 24) as f32) - 0.5
    })
}

fn bucket(v: &Vector, bits: usize) -> usize {
    v[..bits]
        .iter()
        .fold(0, |key, x| 2 * key + usize::from(*x >= 0.0))
}

fn execute(e: &mut Engine, host: &HostContext, cmd: Value) -> CommandResult {
    let program: Program =
        serde_json::from_value(json!({"version": VERSION, "commands": [cmd]})).unwrap();
    e.execute(&program, host).unwrap().remove(0)
}

fn write(e: &mut Engine, changes: Vec<Value>) {
    let writer = HostContext::new("writer", ["g".to_owned()]);
    let cmd = json!({"op":"write", "graph_id":"g", "changes": changes});
    assert!(matches!(
        execute(e, &writer, cmd),
        CommandResult::Committed { .. }
    ));
}

fn node(id: &str) -> Value {
    json!({"change":"assert", "fact":{"kind":"node", "id":id, "entity_id":id, "space_id":"s"}})
}

fn initialize(e: &mut Engine, bits: usize) {
    write(
        e,
        vec![json!({"change":"assert", "fact":{
        "kind":"embedding_space", "id":"bench", "revision":"1", "encoder":"bench",
        "encoder_version":"1", "preprocessing":"none", "dimensions":DIMS, "metric":"cosine_distance"}})],
    );
    // The full fixed codebook, including unoccupied buckets. Neither the
    // probes nor the existence of a seed depends on hidden vectors.
    let count = 1 << bits;
    for start in (0..count).step_by(BATCH) {
        write(
            e,
            (start..(start + BATCH).min(count))
                .map(|b| node(&format!("b{b}")))
                .collect(),
        );
    }
}

fn indexed(i: usize, v: Vector, bits: usize, valid: Value, hidden: bool) -> [Value; 3] {
    let id = format!("n{i:08}");
    let readers = if hidden { json!(["other"]) } else { json!([]) };
    // This synthetic corpus has one embedding per subject. Membership
    // carries the same readers and validity as the vector it summarizes.
    [
        node(&id),
        json!({"change":"assert", "fact":{"kind":"embedding", "id":format!("e{i:08}"),
            "space":{"id":"bench","revision":"1"}, "subject":{"kind":"node","node_id":id},
            "vector":v, "valid_time":valid, "readers":readers}}),
        json!({"change":"assert", "fact":{"kind":"edge", "id":format!("m{i:08}"),
            "predicate":"member", "from":format!("b{}", bucket(&v,bits)), "to":id,
            "valid_time":valid, "readers":readers}}),
    ]
}

fn evaluate(e: &mut Engine, principal: &str, plan: Value) -> QueryResult {
    let reader = HostContext::new(principal, Vec::<String>::new());
    let cmd = json!({"op":"evaluate","value":plan});
    let CommandResult::Queried { result } = execute(e, &reader, cmd) else {
        panic!("expected query result")
    };
    assert_eq!(result.coverage, Coverage::Complete);
    *result
}

fn candidates(query: &Vector, bits: usize, as_of: i64, valid_at: i64) -> Value {
    let home = bucket(query, bits);
    let mut seeds = vec![format!("b{home}")];
    seeds.extend((0..bits).map(|j| format!("b{}", home ^ (1 << j))));
    json!({"kind":"expand", "graph_id":"g", "seeds": seeds,
        "predicates":["member"], "hops":1, "as_of":as_of, "valid_at":valid_at})
}

fn nearest(
    e: &mut Engine,
    principal: &str,
    query: &Vector,
    as_of: i64,
    valid_at: i64,
    probes: Option<usize>,
) -> Vec<Neighbor> {
    let mut plan = json!({"kind":"nearest", "graph_id":"g", "space":{"id":"bench","revision":"1"},
        "query":{"kind":"vector","vector":query}, "k":K, "as_of":as_of, "valid_at":valid_at});
    if let Some(bits) = probes {
        plan["candidates"] = candidates(query, bits, as_of, valid_at);
    }
    let result = evaluate(e, principal, plan);
    assert_eq!(result.exactness, Some(Exactness::Exact));
    result.neighbors
}

fn ids(hits: &[Neighbor]) -> Vec<&str> {
    hits.iter().map(|h| h.embedding_id.as_str()).collect()
}

fn overlap(oracle: &[Neighbor], control: &[Neighbor]) -> usize {
    let expected: BTreeSet<_> = ids(oracle).into_iter().collect();
    let returned: BTreeSet<_> = ids(control).into_iter().collect();
    assert_eq!(oracle.len(), K);
    assert_eq!(expected.len(), K);
    assert!(control.len() <= K);
    assert_eq!(returned.len(), control.len());
    expected.intersection(&returned).count()
}

// Only the benchmark simulates a fallback. Always account for raw misses
// first; a control that found nothing must not earn 100% recall.
fn with_fallback<'a>(oracle: &'a [Neighbor], control: &'a [Neighbor]) -> &'a [Neighbor] {
    if control.len() < K {
        oracle
    } else {
        control
    }
}

// Regenerate the corpus in order. Check both plans against an exhaustive
// selection independent of the graph edges and of A4's streaming ranking.
// Padded IDs sort in row order, including at ties.
fn check(n: usize, query: &Vector, bits: usize, valid_at: i64, rankings: [&[Neighbor]; 2]) {
    let mut seed = DATA_SEED;
    let mut best = [Vec::new(), Vec::new()];
    for i in 0..n {
        let v = vector(&mut seed);
        if i.is_multiple_of(4) || (i % 100) as i64 > valid_at {
            continue;
        }
        let score = EmbeddingMetric::CosineDistance.distance(query, &v);
        let differences = (0..bits)
            .filter(|&j| (query[j] >= 0.0) != (v[j] >= 0.0))
            .count();
        for top in best.iter_mut().take(if differences <= 1 { 2 } else { 1 }) {
            let at = top.partition_point(|&(s, _)| s <= score);
            if at < K {
                top.insert(at, (score, i));
                top.truncate(K);
            }
        }
    }
    for (got, want) in rankings.into_iter().zip(best) {
        assert_eq!(got.len(), want.len());
        for (rank, (hit, (score, i))) in got.iter().zip(want).enumerate() {
            assert_eq!(hit.rank as usize, rank + 1);
            assert_eq!(hit.embedding_id, format!("e{i:08}"));
            assert_eq!(hit.score, score);
        }
    }
}

fn size(name: &str, default: usize, range: std::ops::RangeInclusive<usize>) -> usize {
    let value = match std::env::var(name) {
        Ok(v) => v.parse().unwrap_or_else(|_| panic!("invalid {name}")),
        Err(std::env::VarError::NotPresent) => default,
        Err(err) => panic!("{name}: {err}"),
    };
    assert!(range.contains(&value), "{name} must be in {range:?}");
    value
}

#[test]
fn recall_at_ten_against_a4() {
    let n = size("WEAVE_C5_VECTORS", 256, 256..=10_000_000);
    let samples = size("WEAVE_C5_QUERIES", 2, 1..=128);
    let bits = ((n / 16).ilog2() as usize).min(DIMS);
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(1_000));
    let mut e = Engine::open_with_clock(dir.path().join("recall.db"), clock.clone()).unwrap();
    initialize(&mut e, bits);
    let mut seed = DATA_SEED;
    let mut now = 1_000;
    for start in (0..n).step_by(BATCH) {
        now += 1;
        clock.set(now);
        let changes = (start..(start + BATCH).min(n))
            .flat_map(|i| {
                indexed(
                    i,
                    vector(&mut seed),
                    bits,
                    json!({"start":i%100}),
                    i.is_multiple_of(4),
                )
            })
            .collect();
        write(&mut e, changes);
    }
    // A one-fact head keeps per-read revision verification independent of batch size.
    now += 1;
    clock.set(now);
    write(&mut e, vec![node("loaded")]);
    let mut queries = QUERY_SEED;
    let mut rows = vec![];
    let mut total = 0;
    let mut after_fallback = 0;
    let mut fallbacks = 0;
    for j in 0..samples {
        let query = vector(&mut queries);
        let valid_at = if j.is_multiple_of(2) { 99 } else { 49 };
        let control = nearest(&mut e, "reader", &query, now, valid_at, Some(bits));
        let oracle = nearest(&mut e, "reader", &query, now, valid_at, None);
        check(n, &query, bits, valid_at, [&oracle, &control]);
        let hits = overlap(&oracle, &control);
        total += hits;
        after_fallback += overlap(&oracle, with_fallback(&oracle, &control));
        fallbacks += usize::from(control.len() < K);
        rows.push(
            json!({"query":j, "valid_at":valid_at, "oracle":ids(&oracle),
            "control":ids(&control), "overlap":hits, "underfilled":control.len()<K}),
        );
    }
    let report = json!({"profile":"weave-c5-sign-control/1", "protocol":VERSION,
        "store":weave_engine::STORAGE_VERSION, "vectors":n, "dimensions":DIMS,
        "bits":bits, "data_seed":DATA_SEED, "query_seed":QUERY_SEED, "as_of":now,
        "queries":samples, "raw_recall_at_10": total as f64 / (K*samples) as f64,
        "simulated_fallbacks":fallbacks,
        "recall_at_10_with_fallback":after_fallback as f64 / (K*samples) as f64, "rows":rows});
    println!("{report}");
}

#[test]
fn hidden_exact_match_does_not_change_probes_or_oracle() {
    let clock = Arc::new(ManualClock::new(100));
    let mut e = Engine::memory_with_clock(clock.clone()).unwrap();
    let bits = 4;
    initialize(&mut e, bits);
    let query = [1.0; DIMS];
    let mut near = query;
    near[5] = 0.0;
    let [subject, embedding, membership] =
        indexed(100, query, bits, json!({"start":50,"end":51}), true);
    write(
        &mut e,
        (0..K + 1)
            .flat_map(|i| indexed(i, near, bits, json!({"start":0}), false))
            .chain([subject])
            .collect(),
    );
    // The two recorded states differ only by a hidden vector and its hidden edge.
    clock.set(200);
    write(&mut e, vec![embedding, membership]);
    // Check membership separately: even a leaked edge could be masked by
    // A4's independent authorization of the embedding.
    let before = evaluate(&mut e, "reader", candidates(&query, bits, 100, 50));
    let after = evaluate(&mut e, "reader", candidates(&query, bits, 200, 50));
    // Node origins cite content-based revision IDs, which necessarily change.
    assert!(before
        .graph
        .nodes
        .iter()
        .map(|n| &n.id)
        .eq(after.graph.nodes.iter().map(|n| &n.id)));
    assert_eq!(before.graph.edges, after.graph.edges);
    assert_eq!(before.graph.edges.len(), K + 1);
    let privileged = evaluate(&mut e, "other", candidates(&query, bits, 200, 50));
    assert_eq!(privileged.graph.edges.len(), K + 2);
    for probes in [None, Some(bits)] {
        let before = nearest(&mut e, "reader", &query, 100, 50, probes);
        let after = nearest(&mut e, "reader", &query, 200, 50, probes);
        assert_eq!(before, after);
        assert_eq!(before.len(), K);
        // Positive controls: the exact match exists for the other reader,
        // but only once recorded and within its half-open validity.
        assert_eq!(
            nearest(&mut e, "other", &query, 200, 50, probes)[0].embedding_id,
            "e00000100"
        );
        for (as_of, valid_at) in [(100, 50), (200, 49), (200, 51)] {
            assert_eq!(
                nearest(&mut e, "other", &query, as_of, valid_at, probes),
                before
            );
        }
    }
}

#[test]
fn empty_probes_cost_recall_even_when_exact_fallback_fills_all_slots() {
    let mut e = Engine::memory_with_clock(Arc::new(ManualClock::new(100))).unwrap();
    initialize(&mut e, 4);
    write(
        &mut e,
        (0..K)
            .flat_map(|i| indexed(i, [1.0; DIMS], 4, json!({"start":0}), false))
            .collect(),
    );
    let query = [-1.0; DIMS];
    let control = nearest(&mut e, "reader", &query, 100, 50, Some(4));
    let oracle = nearest(&mut e, "reader", &query, 100, 50, None);
    assert!(control.is_empty());
    assert_eq!(overlap(&oracle, &control), 0);
    assert_eq!(with_fallback(&oracle, &control), oracle);
    assert_eq!(overlap(&oracle, &oracle), K);
}

// Test-only index experiment; no production ranking hook.
#[path = "embedding_recall/projection.rs"]
mod projection;

//! Test-only multi-table cosine projection index. A complete, already
//! authorized A4 snapshot is the *only* input; we never index the raw store.
//! This small experiment exercises candidate generation before reranking,
//! not an implementation of the scalable or incremental index in #43.

use super::*;
use weave_contract::embedding::{EmbeddingFact, EmbeddingSpace, MAX_K};

const TABLES: usize = 4;
const BITS: usize = 8;
const BUCKETS: usize = 1 << BITS;
const PROJECTION_SEED: u64 = 0x5e21_96cf_6eed_678f;
const HOLDOUT_SEED: u64 = 0x3e92_439b_9a36_fef2;

struct ProjectionIndex<'a> {
    space: &'a EmbeddingSpace,
    corpus: &'a [EmbeddingFact],
    planes: [[[f32; DIMS]; BITS]; TABLES],
    tables: Vec<Vec<Vec<usize>>>,
}

fn signature(planes: &[[f32; DIMS]; BITS], vector: &[f32]) -> usize {
    planes.iter().fold(0, |key, plane| {
        let dot = plane
            .iter()
            .zip(vector)
            .map(|(&x, &y)| f64::from(x) * f64::from(y))
            .sum::<f64>();
        2 * key + usize::from(dot >= 0.0)
    })
}

impl<'a> ProjectionIndex<'a> {
    /// The caller obtained this complete snapshot with exact nearest at
    /// MAX_K, in the intended read scope. A full-size response cannot prove
    /// there were no additional embeddings: refuse even exactly MAX_K.
    fn build(snapshot: &'a QueryResult) -> Option<Self> {
        let [space] = snapshot.graph.embedding_spaces.as_slice() else {
            return None;
        };
        let corpus = snapshot.graph.embeddings.as_slice();
        if snapshot.coverage != Coverage::Complete
            || snapshot.exactness != Some(Exactness::Exact)
            || corpus.len() >= MAX_K as usize
            || space.metric != EmbeddingMetric::CosineDistance
            || space.dimensions as usize != DIMS
            || corpus.iter().any(|e| {
                e.space.id != space.id
                    || e.space.revision != space.revision
                    || space.validate_vector(&e.vector).is_err()
            })
        {
            return None;
        }
        let hit_ids: BTreeSet<_> = snapshot.neighbors.iter().map(|n| &n.embedding_id).collect();
        let fact_ids: BTreeSet<_> = corpus.iter().map(|e| &e.id).collect();
        if hit_ids != fact_ids
            || hit_ids.len() != corpus.len()
            || hit_ids.len() != snapshot.neighbors.len()
        {
            return None;
        }
        // Fixed, data-independent Rademacher projections. No centroid,
        // normalization or training process learns from restricted rows.
        let mut seed = PROJECTION_SEED;
        let planes = std::array::from_fn(|_| {
            std::array::from_fn(|_| {
                std::array::from_fn(|_| {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    if seed & 1 == 0 {
                        -1.0
                    } else {
                        1.0
                    }
                })
            })
        });
        let mut tables = vec![vec![vec![]; BUCKETS]; TABLES];
        for (i, fact) in corpus.iter().enumerate() {
            for (table, plane) in tables.iter_mut().zip(&planes) {
                table[signature(plane, &fact.vector)].push(i);
            }
        }
        Some(Self {
            space,
            corpus,
            planes,
            tables,
        })
    }

    fn probe(&self, query: &Vector) -> Probe {
        self.space.validate_vector(query).unwrap();
        let mut found = BTreeSet::new();
        // One exact bucket and eight Hamming-distance-one buckets per table.
        // Union before reranking so one row can never occupy multiple slots.
        for (table, planes) in self.tables.iter().zip(&self.planes) {
            let home = signature(planes, query);
            for key in std::iter::once(home).chain((0..BITS).map(|j| home ^ (1 << j))) {
                found.extend(table[key].iter().copied());
            }
        }
        let candidates = found.len();
        let exactness = if candidates == self.corpus.len() {
            Exactness::Exact
        } else {
            Exactness::Approximate
        };
        let mut ranked: Vec<_> = found
            .into_iter()
            .map(|i| {
                let fact = &self.corpus[i];
                (self.space.metric.distance(query, &fact.vector), fact)
            })
            .collect();
        ranked.sort_by(|(sa, a), (sb, b)| {
            sa.total_cmp(sb)
                .then_with(|| a.subject.cmp(&b.subject))
                .then_with(|| a.id.cmp(&b.id))
        });
        let hits = ranked
            .into_iter()
            .take(K)
            .enumerate()
            .map(|(i, (score, fact))| Neighbor {
                rank: i as u32 + 1,
                score,
                subject: fact.subject.clone(),
                embedding_id: fact.id.clone(),
            })
            .collect();
        Probe {
            candidates,
            exactness,
            hits,
        }
    }
}

#[derive(Debug, PartialEq)]
struct Probe {
    candidates: usize,
    exactness: Exactness,
    hits: Vec<Neighbor>,
}

impl Probe {
    fn complete<F: FnOnce() -> Vec<Neighbor>>(self, fallback: F) -> (Exactness, Vec<Neighbor>) {
        if self.hits.len() < K {
            (Exactness::Exact, fallback())
        } else {
            (self.exactness, self.hits)
        }
    }
}

// Use only the regular A4 plan to obtain the exact, visible snapshot. This
// is not a fast public export: A4 must score and materialize it first.
// No raw store access, elevation or cross-reader cache is involved.
fn read_scope(
    e: &mut Engine,
    principal: &str,
    query: &Vector,
    k: u32,
    as_of: i64,
    valid_at: i64,
    candidates: Option<Value>,
) -> QueryResult {
    let mut plan = json!({"kind":"nearest", "graph_id":"g", "space":{"id":"bench","revision":"1"},
        "query":{"kind":"vector","vector":query}, "k":k, "as_of":as_of, "valid_at":valid_at});
    if let Some(candidates) = candidates {
        plan["candidates"] = candidates;
    }
    let reader = HostContext::new(principal, Vec::<String>::new());
    let CommandResult::Queried { result } =
        execute(e, &reader, json!({"op":"evaluate","value":plan}))
    else {
        panic!("expected query result");
    };
    assert_eq!(result.exactness, Some(Exactness::Exact));
    *result
}

fn snapshot(e: &mut Engine, principal: &str, as_of: i64, valid_at: i64) -> QueryResult {
    read_scope(e, principal, &[1.0; DIMS], MAX_K, as_of, valid_at, None)
}

fn fixture() -> (Engine, Arc<ManualClock>) {
    let clock = Arc::new(ManualClock::new(100));
    let mut e = Engine::memory_with_clock(clock.clone()).unwrap();
    initialize(&mut e, 5);
    let mut seed = DATA_SEED;
    write(
        &mut e,
        (0..512)
            .flat_map(|i| {
                indexed(
                    i,
                    vector(&mut seed),
                    5,
                    json!({"start":i%100}),
                    i.is_multiple_of(4),
                )
            })
            .collect(),
    );
    // Known small head, while retaining the historical snapshot.
    clock.set(101);
    write(&mut e, vec![node("loaded"), node("hidden-subject")]);
    (e, clock)
}

#[test]
fn real_projection_recall_against_a4() {
    let (mut e, _) = fixture();
    // Keep the original eight queries as calibration; an optional second
    // fixed stream measures generalization without changing index settings.
    let holdout = size("WEAVE_C5_PROJECTION_HOLDOUT", 0, 0..=1) == 1;
    let (query_seed, samples) = if holdout {
        (HOLDOUT_SEED, 16)
    } else {
        (QUERY_SEED, 4)
    };
    let mut seed = query_seed;
    let mut rows = vec![];
    let mut raw = 0;
    let mut delivered = 0;
    let mut approximate = 0;
    let mut fallback_count = 0;
    for valid_at in [99, 49] {
        let snap = snapshot(&mut e, "reader", 101, valid_at);
        let expected: BTreeSet<_> = (0..512)
            .filter(|i| i % 4 != 0 && (i % 100) as i64 <= valid_at)
            .map(|i| format!("e{i:08}"))
            .collect();
        assert_eq!(
            snap.graph
                .embeddings
                .iter()
                .map(|v| v.id.clone())
                .collect::<BTreeSet<_>>(),
            expected
        );
        let index = ProjectionIndex::build(&snap).unwrap();
        for j in 0..samples {
            let query = vector(&mut seed);
            let oracle = nearest(&mut e, "reader", &query, 101, valid_at, None);
            let probe = index.probe(&query);
            assert_eq!(probe, index.probe(&query));
            assert!(probe
                .hits
                .iter()
                .all(|n| expected.contains(&n.embedding_id)));
            assert_eq!(
                probe.exactness == Exactness::Exact,
                probe.candidates == expected.len()
            );
            // Compare original A4 ranking scores and ordering independently
            // against the established control oracle from the earlier test.
            let control = nearest(&mut e, "reader", &query, 101, valid_at, Some(5));
            check(512, &query, 5, valid_at, [&oracle, &control]);
            let hits = overlap(&oracle, &probe.hits);
            let candidates = probe.candidates;
            let underfilled = probe.hits.len() < K;
            let raw_ids: Vec<_> = ids(&probe.hits).into_iter().map(str::to_owned).collect();
            let raw_label = probe.exactness;
            // Each returned distance and rank must still have A4 semantics,
            // even for hits missing from the exact oracle's top ten.
            for (i, hit) in probe.hits.iter().enumerate() {
                let fact = snap
                    .graph
                    .embeddings
                    .iter()
                    .find(|e| e.id == hit.embedding_id)
                    .unwrap();
                assert_eq!(hit.rank as usize, i + 1);
                assert_eq!(hit.score, index.space.metric.distance(&query, &fact.vector));
                assert_eq!(hit.subject, fact.subject);
                if i > 0 {
                    let prior = &probe.hits[i - 1];
                    assert!(prior
                        .score
                        .total_cmp(&hit.score)
                        .then_with(|| prior.subject.cmp(&hit.subject))
                        .then_with(|| prior.embedding_id.cmp(&hit.embedding_id))
                        .is_le());
                }
            }
            let (exactness, result) =
                probe.complete(|| nearest(&mut e, "reader", &query, 101, valid_at, None));
            let delivered_hits = overlap(&oracle, &result);
            if exactness == Exactness::Exact {
                assert_eq!(result, oracle);
            }
            raw += hits;
            delivered += delivered_hits;
            approximate += usize::from(exactness == Exactness::Approximate);
            fallback_count += usize::from(underfilled);
            rows.push(
                json!({"query":j, "valid_at":valid_at, "visible":expected.len(),
                "candidates":candidates,"raw":raw_ids,"oracle":ids(&oracle),"overlap":hits,
                "fallback":underfilled,"raw_exactness":raw_label,"exactness":exactness,"delivered_overlap":delivered_hits}),
            );
        }
    }
    assert!(approximate > 0, "test must exercise a pruned candidate set");
    let denom = (rows.len() * K) as f64;
    println!(
        "{}",
        json!({"profile":"weave-c5-projection-index-experiment/1",
        "protocol":VERSION,"store":weave_engine::STORAGE_VERSION,
        "vectors":512,"dimensions":DIMS,"data_seed":DATA_SEED,"query_seed":query_seed,"holdout":holdout,
        "projection_seed":PROJECTION_SEED,"tables":TABLES,"bits":BITS,
        "raw_recall_at_10":raw as f64/denom, "delivered_recall_at_10":delivered as f64/denom,
        "approximate_queries":approximate,"exact_fallbacks":fallback_count,"rows":rows})
    );
}

#[test]
fn projection_indexes_only_the_same_readers_visible_time_slice() {
    let (mut e, clock) = fixture();
    let query = [1.0; DIMS];
    let before = snapshot(&mut e, "reader", 101, 50);
    let a = ProjectionIndex::build(&before).unwrap().probe(&query);
    clock.set(200);
    let [_, hidden, _] = indexed(513, query, 5, json!({"start":50,"end":51}), true);
    let mut hidden = hidden;
    hidden["fact"]["subject"]["node_id"] = json!("hidden-subject");
    write(&mut e, vec![hidden]);
    let after = snapshot(&mut e, "reader", 200, 50);
    let b = ProjectionIndex::build(&after).unwrap().probe(&query);
    assert_eq!(a, b);
    let admin = snapshot(&mut e, "other", 200, 50);
    let c = ProjectionIndex::build(&admin).unwrap().probe(&query);
    assert_eq!(c.hits[0].embedding_id, "e00000513");
    for (recorded, valid) in [(101, 50), (200, 49), (200, 51)] {
        let snap = snapshot(&mut e, "other", recorded, valid);
        assert!(snap.graph.embeddings.iter().all(|v| v.id != "e00000513"));
    }
    let old = snapshot(&mut e, "reader", 101, 50);
    assert_eq!(a, ProjectionIndex::build(&old).unwrap().probe(&query));
}

#[test]
fn fresh_index_respects_graph_scope_and_corrected_or_retracted_vector() {
    let (mut e, clock) = fixture();
    let query = [1.0; DIMS];
    let [member_node, mut member_embedding, member_edge] =
        indexed(600, query, 5, json!({"start":0}), false);
    clock.set(200);
    write(
        &mut e,
        vec![member_node, member_embedding.clone(), member_edge],
    );
    let scope = |when| candidates(&query, 5, when, 50);
    let at = |e: &mut Engine, when| {
        let c = scope(when);
        read_scope(e, "reader", &query, MAX_K, when, 50, Some(c))
    };
    let old = at(&mut e, 200);
    let old_index = ProjectionIndex::build(&old).unwrap();
    let p = old_index.probe(&query);
    assert_eq!(p.hits[0].embedding_id, "e00000600");
    let oracle = read_scope(
        &mut e,
        "reader",
        &query,
        K as u32,
        200,
        50,
        Some(scope(200)),
    );
    assert_eq!(oracle.neighbors[0], p.hits[0]);
    clock.set(300);
    // Correct only the embedding. The fixture edge is benign A3 application
    // data, not the projection index. A new read sees the corrected vector.
    member_embedding["change"] = json!("correct");
    member_embedding["fact"]["vector"] = json!(query.map(|x| -x));
    write(&mut e, vec![member_embedding]);
    let corrected = at(&mut e, 300);
    let fact = corrected
        .graph
        .embeddings
        .iter()
        .find(|f| f.id == "e00000600")
        .unwrap();
    assert_eq!(fact.vector, query.map(|x| -x));
    assert_ne!(ProjectionIndex::build(&corrected).unwrap().probe(&query), p);
    clock.set(400);
    write(
        &mut e,
        vec![json!({"change":"retract", "target":{"kind":"embedding","id":"e00000600"}})],
    );
    let retracted = at(&mut e, 400);
    assert!(retracted
        .graph
        .embeddings
        .iter()
        .all(|v| v.id != "e00000600"));
    assert!(ProjectionIndex::build(&retracted)
        .unwrap()
        .probe(&query)
        .hits
        .iter()
        .all(|n| n.embedding_id != "e00000600"));
    assert_eq!(
        ProjectionIndex::build(&at(&mut e, 200))
            .unwrap()
            .probe(&query),
        p
    );
}

#[test]
fn actual_a4_partial_coverage_is_not_admitted_to_index() {
    let (mut e, clock) = fixture();
    let writer = HostContext::new("writer", ["g".to_owned(), "h".to_owned()]);
    let mut private = node("secret");
    private["fact"]["readers"] = json!(["other"]);
    let CommandResult::Committed { revision, .. } = execute(
        &mut e,
        &writer,
        json!({"op":"write", "graph_id":"h", "changes":[private]}),
    ) else {
        panic!("expected commit");
    };
    clock.set(200);
    let [n, mut embedding, _] = indexed(515, [1.0; DIMS], 5, json!({"start":0}), false);
    embedding["fact"]["derived_nodes"] =
        json!([{"graph_id":"h","revision":revision,"node_id":"secret"}]);
    write(&mut e, vec![n, embedding]);
    let partial = snapshot(&mut e, "reader", 200, 50);
    assert_eq!(partial.coverage, Coverage::Partial);
    assert!(ProjectionIndex::build(&partial).is_none());
    // Refusal means the caller must use the exact A4 result (with its
    // original partial coverage), not report a complete approximate answer.
    let exact = read_scope(&mut e, "reader", &[1.0; DIMS], K as u32, 200, 50, None);
    assert_eq!(exact.coverage, Coverage::Partial);
    let privileged = snapshot(&mut e, "other", 200, 50);
    assert_eq!(privileged.coverage, Coverage::Complete);
    assert_eq!(
        ProjectionIndex::build(&privileged)
            .unwrap()
            .probe(&[1.0; DIMS])
            .hits[0]
            .embedding_id,
        "e00000515"
    );
}

#[test]
fn projection_falls_back_to_real_exact_when_underfilled() {
    let clock = Arc::new(ManualClock::new(100));
    let mut e = Engine::memory_with_clock(clock).unwrap();
    initialize(&mut e, 4);
    // Distinct powers of two guarantee a nonzero dot with any ±1 plane.
    // Negating the vector complements *every* signature bit.
    let stored: Vector = std::array::from_fn(|i| (1u32 << i) as f32);
    let query = stored.map(|x| -x);
    write(
        &mut e,
        (0..K)
            .flat_map(|i| indexed(i, stored, 4, json!({"start":0}), false))
            .collect(),
    );
    let snap = snapshot(&mut e, "reader", 100, 50);
    let index = ProjectionIndex::build(&snap).unwrap();
    let probe = index.probe(&query);
    assert_eq!(probe.hits.len(), 0);
    let oracle = nearest(&mut e, "reader", &query, 100, 50, None);
    assert_eq!(overlap(&oracle, &probe.hits), 0);
    let (label, hits) = probe.complete(|| nearest(&mut e, "reader", &query, 100, 50, None));
    assert_eq!(label, Exactness::Exact);
    assert_eq!(hits, oracle);
}

#[test]
fn actual_a4_full_size_snapshot_is_not_certified_complete() {
    let clock = Arc::new(ManualClock::new(100));
    let mut e = Engine::memory_with_clock(clock).unwrap();
    initialize(&mut e, 4);
    let stored = [1.0; DIMS];
    write(
        &mut e,
        (0..MAX_K as usize)
            .flat_map(|i| indexed(i, stored, 4, json!({"start":0}), false))
            .collect(),
    );
    let snap = snapshot(&mut e, "reader", 100, 50);
    assert_eq!(snap.graph.embeddings.len(), MAX_K as usize);
    assert_eq!(snap.coverage, Coverage::Complete);
    assert!(
        ProjectionIndex::build(&snap).is_none(),
        "full-sized result cannot certify that no hits were truncated"
    );
}

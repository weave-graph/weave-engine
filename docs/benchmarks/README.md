# Validation and performance evidence

Start with the current native science reports. The [validation guide](../SCIENCE_VALIDATION.md)
explains their commands, independent references, measurement boundaries and limits.
For implementation status and platform verification, read [status](../STATUS.md).
This directory preserves earlier workloads as historical evidence; their sizes
and timing boundaries differ from the current science workload.

## Recall@10 calibration (C5, #43)

[Run on 31 December 2026](embedding-recall-control-2026-12-31.json):
**36/80 hits (0.45)** for a deliberately lossy candidate control. Every
query returned ten results, so an underfill fallback alone would not have
detected the misses. This is a check of the measurement, **not** recall
of an engine ANN index. Both A4 plans still return `exactness: exact`
within their respective scopes. No runtime, schema or protocol change.

```sh
WEAVE_C5_VECTORS=512 WEAVE_C5_QUERIES=8 \
  cargo test --locked -p weave-engine --test embedding_recall -- --nocapture
```

[Workload](../../crates/weave-engine/tests/embedding_recall.rs): A2 writes
one synthetic 16-D cosine vector per node to temporary SQLite, with a
separate random stream for held-out queries. Every fourth vector is private
to another reader. Row *i* is valid starting at *i* mod 100; queries alternate
`valid_at` 99 and 49. Both plans read the same recorded state as the same
reader. The oracle is whole-space A4 `nearest`. The control uses A3 `expand`
as the A4 candidate set: probe the signs of the first
`min(16, floor(log2(N/16)))` components and all one-bit neighbors. All bucket
nodes exist up front. Membership edges copy each vector's readers and
validity. These edges are synthetic fixtures, not a general indexing policy.

Raw recall is the number of distinct embedding IDs in both top tens, summed
over queries and divided by 10 × query count. Underfilled probes count as
misses for missing slots; simulated exact fallback is reported separately.
Partial coverage or duplicate hits fail the test. An exhaustive regeneration
checks ranks, IDs and scores using the contract distance without reading
membership edges. Separate cases test empty probes and two recorded states
differing only by a hidden exact match and its membership, including a
second reader and both boundaries of a half-open validity interval.

Normal tests use 256 vectors and two queries. The arguments above allow
256–10,000,000 vectors and 1–128 queries. Large runs need a separately sized
temporary volume (three facts per vector plus buckets) and a full scan per
query. Sixteen dimensions keep even 10M vectors below A4's scan budget;
this does not model high-dimensional text embeddings. Neither 1M nor 10M
was measured here. C5 still needs an opt-in index with exact fallback,
incremental maintenance, permission and time checks on that path, and a
predeclared recall threshold evaluated at both sizes.

## Authenticated service (B3)

[Service load, 20 October 2026](service-load-2026-10-20.json) was recorded
with `cargo run --release --locked -p weave-service --example load`, one run
per scenario, on one AMD Ryzen 9 7950X (32 logical CPUs, 125 GiB, NVMe)
running Linux 7.2.6 with rustc 1.98.1. Server and clients share the host
over loopback. Each client is its own registry user with one keep-alive
HTTP/1.1 connection over TLS 1.3. Every request takes the full path: token
or OIDC verification, registry standing check, engine call and an fsynced
audit append before the response. A read is a `query` of one node's edges;
a write asserts a node and an edge with minted IDs. 20 s measured after 2 s
of warm-up, unless noted.

| Scenario (50 clients unless noted) | Requests/s | Reads/s | Writes/s | Read p50 / p99 ms | Write p50 / p99 ms |
|---|---:|---:|---:|---:|---:|
| 1 tenant, API tokens, 20% writes | 708.7 | 565.8 | 142.9 | 69.8 / 88.9 | 70.6 / 90.6 |
| 1 tenant, OIDC ID tokens, 20% writes | 712.6 | 569.0 | 143.7 | 69.6 / 86.1 | 70.3 / 86.7 |
| 1 tenant, reads only | 797.7 | 797.7 | — | 61.6 / 78.5 | — |
| 1 tenant, writes only | 487.9 | — | 487.9 | — | 101.5 / 118.3 |
| 1 tenant, **1 client**, 20% writes | 709.4 | 565.5 | 143.9 | 1.18 / 2.78 | 1.82 / 4.56 |
| 2 tenants, 20% writes (10 s) | 1,281.6 | 1,023.4 | 258.2 | 38.5 / 52.2 | 39.3 / 52.3 |
| 5 tenants, 20% writes | 2,317.5 | 1,856.9 | 460.6 | 21.0 / 29.5 | 21.6 / 30.4 |
| 10 tenants, 20% writes (10 s) | 2,028.9 | 1,626.0 | 402.9 | 25.0 / 37.5 | 22.7 / 34.6 |
| 25 tenants, 20% writes (10 s) | 1,367.3 | 1,093.8 | 273.5 | 42.2 / 47.5 | 26.9 / 32.6 |
| 50 tenants, 1 client each, 20% writes | 1,103.3 | 885.0 | 218.4 | 54.0 / 68.8 | 12.4 / 17.3 |

No request failed, and every tenant's audit chain verified afterwards. Read
these numbers with the service's concurrency model in mind: **a tenant runs
one request at a time**, so one tenant serves about 710 requests/s whether 1
or 50 clients send them, and 50 clients see about 70 ms of queueing. Tenants
run in parallel up to about 5 to 10 active tenants on this host; beyond that
throughput falls for reasons not established here (an audit log at
`synchronous=NORMAL` did not change it). The fsynced audit append is a large
part of single-tenant service time (1,152 requests/s without it, in an
exploratory build that was not shipped). The JSON report lists the findings
and every scenario's full latency distribution.

## Fact-level writes (A2)

| Report | Recorded scope | Result |
|---|---|---|
| [Fact writes, 19 October 2026](fact-writes-2026-10-19.json) | `cargo run --release --example fact_write_benchmark`; contract 0.22.0, store 30; graphs of 10k, 100k and 1M facts (half nodes, half edges); 200 single-fact commits each on an on-disk WAL store; one AMD Ryzen 9 7950X Linux host | Median single-fact commit 0.89–0.90 ms at every size; mean growth 2.5–2.6 KB per commit |

## Recorded-time selection (A3)

| Report | Recorded scope | Result |
|---|---|---|
| [Embedding upsert and exact nearest, 20 October 2026](embeddings-2026-10-20.json) | `cargo run --release --example embedding_benchmark -- 100000 1536 1000`; contract 0.24.0, store 31; 100,000 embeddings of 1,536 dimensions (cosine) on 100,000 nodes, written in 100 fact writes of 1,000, then 5 single-embedding writes; 5 exact top-10 `nearest` over the whole space by a reader who sees 90% of it, with and without `valid_at`; one AMD Ryzen 9 7950X Linux host | Load 34.7 s (330 ms per 1,000-embedding write, flat from first to last); single-embedding upsert 1.19 ms median at full size; whole-space exact top-10 7.09 s median, 3.62 s with `valid_at` selecting half; 2.1 GB store; peak RSS 265 MB, not raised by the rankings |
| [As-of selection, 20 October 2026](as-of-selection-2026-10-20.json) | `cargo run --release --example as_of_benchmark`; contract 0.23.0, store 30; 10k and 1M single-fact revisions on one branch of an on-disk WAL store; 500 `expand` reads `as_of` uniformly random recorded times, each checked against the state recorded then, plus the same read pinned to the head; one AMD Ryzen 9 7950X Linux host | Median as-of read 0.43 ms at 10k and 0.46 ms at 1M revisions (pinned 0.46 and 0.48 ms): selection cost does not grow with history length beyond index depth |

## Phase A baseline (A6)

[Phase A paths, 20 October 2026](phase-a-2026-10-20.json) was recorded with
`cargo run --release --locked -p weave-engine --example phase_a_benchmark`
on contract 0.24.0 and store 31. The host was one AMD Ryzen 9 7950X (32
logical CPUs, 125 GiB) running Linux, with rustc 1.98.1. The source was main
at `5e2a1d9`, after A4 part 2 (#62, streaming exact `nearest`), plus the new
example; no engine source was changed.

Each graph is two fifths nodes, two fifths `located_at` edges and one fifth
32-dimensional embeddings, loaded in 100k-change fact writes into an on-disk
WAL store. Each sample is one `Engine::execute` call. It includes decoding,
authorization and result construction, but not JSON output. Every result is
checked for the expected shape.

| Operation (median / p95, ms) | 100k facts | 1M facts |
|---|---:|---:|
| Single-fact commit (200 samples) | 0.84 / 1.15 | 0.85 / 1.20 |
| `expand`, 2 hops both ways (200) | 1.63 / 1.66 | 1.71 / 1.73 |
| The same `expand` `as_of` a recorded time (200) | 1.69 / 1.71 | 1.73 / 1.76 |
| `changes` between consecutive commits, 1 fact (200) | 0.45 / 0.47 | 0.47 / 0.48 |
| `changes` across 199 commits, 199 facts (30) | 67.5 / 67.8 | 68.7 / 69.0 |
| `nearest` k=10, whole space: 20k / 200k vectors (30) | 548 / 551 | 5,599 / 5,652 |
| `nearest` k=10 within a 2-hop `expand` (200) | 23.0 / 23.4 | 249 / 261 |

The load took 3.8 s for 100k facts and 72 s for 1M facts. Each single-fact
commit grew the store by about 2.5 KB. Peak process RSS was 1.2 GiB and
2.0 GiB respectively, including the load. A run on `9eccd6b`, before #62,
gave the same medians within 10%.

Commit, `expand`, `as_of` and single-fact `changes` stay flat from 100k to 1M
facts. `nearest` grows linearly with the space. In this run, `nearest`
restricted to a small `expand` neighborhood did too, at about a twentieth of
a whole-space scan at both sizes. That was an index-choice problem, fixed
since; see [scoped nearest](#scoped-nearest-a6).

The A2 and A3 reports above measure growth with history length. This report
does not.

## Phase A exit scenario timings (A6)

The [exit scenario check](../PHASE_A_EXIT.md) runs at 5,000 units and 1,000
updates. Each of the three tests imports the fleet, applies the updates and
answers its questions. All four runs below passed. They all report dataset
`sha256:a39c56df…c4f3` and head `fact:sha256:a9790d9d…0874` after the updates,
on every OS.

| Run | `fleet_scenario` | `fleet_hybrid` | `fleet_exit_questions` |
|---|---:|---:|---:|
| [Local Linux, AMD Ryzen 9 7950X](exit-scenario-2026-10-20-local-linux.json) | 101 s | 131 s | 70 s |
| [CI `ubuntu-latest`](exit-scenario-2026-10-20-ci-ubuntu.json) | 322 s | 267 s | 165 s |
| [CI `macos-latest` (arm64)](exit-scenario-2026-10-20-ci-macos.json) | 266 s | 229 s | 123 s |
| [CI `windows-latest`](exit-scenario-2026-10-20-ci-windows.json) | 551 s | 392 s | 352 s |

The CI reports come from the `phase-a-exit` job of PR #64, at `083d3a9`. The
local run was at `473e301`, the same tree as merge `9eccd6b`. Each duration
is the whole `cargo test` invocation. That includes the release build when
the test binary was not yet built, which dominates the first test of each
crate in CI. Shared runners vary from run to run.
## Scoped nearest (A6)

[Scoped nearest, 20 October 2026](scoped-nearest-2026-10-20.json) was
recorded with `cargo run --release --locked -p weave-engine --example
scoped_nearest_benchmark` on contract 0.24.0 and store 31. The host was one
AMD Ryzen 9 7950X Linux machine. The graph has one node, one edge and one
32-dimensional embedding per vector. There are 200 samples each; whole-space
scans have 10.

| Median ms | 20k before | 20k after | 200k before | 200k after |
|---|---:|---:|---:|---:|
| `nearest` k=10 within a 2-hop `expand` (about 5 nodes) | 23.9 | 2.65 | 251 | 2.74 |
| `nearest` k=10 within a `query` of one node's edges | 8.66 | 0.96 | 89.3 | 0.98 |
| `nearest` k=10 over the whole space | 543 | 544 | 5,521 | 5,609 |

"Before" is main at `5e2a1d9`. "After" adds the subject and entity index
hint to the SQLite fact store. A restricted ranking already looked up each
candidate subject's embeddings, but without statistics SQLite served each
lookup from the `predicate` (space) index, which walks the whole space. The
same report shows the separate cost of verifying a large head revision: a
read at a head written as one 50k-change batch takes 0.2–0.5 s, against
0.4 ms at a single-fact head.

## Current native science baseline

| Report | Recorded scope | Result |
|---|---|---|
| [Scientific acceptance, 10 October 2026](science-acceptance-2026-10-10.json) | Optimized science API 0.1.0 / engine contract 0.21.0; real native store and independent graph/vector/time/permission checks | 16 grouped cases passed, 158 native process operations |
| [Science workloads, 10 October 2026](science-benchmark-2026-10-10.json) | 1k/10k input nodes, temporal multigraph, eight-dimensional vectors, shared metadata, two visibility partitions; separate import/query/analytics samples | Both sizes passed; 10k query/analytics medians 172–194 ms including full JSON/provenance output |

These reports describe one Apple M4 Max / arm64 Mac host, an optimized executable
and the recorded dirty integration checkout. They preserve exact binary and
source-tree identities; the base commit is not an exact clean science release
mapping. They are local measurements, not hosted Linux/Windows performance
evidence or a production service-level objective. The same executable digest
appears in both reports. Report SHA-256 values and the full measured table are in
[the recorded baseline](../SCIENCE_VALIDATION.md#recorded-optimized-baseline-10-october-2026).

Reproduce from the repository root:

```sh
cargo build --release --locked -p weave-science
python3 scripts/check_science.py \
  --engine target/release/weave-science \
  --report ../weave-validation/science-acceptance.json --seed 1337
python3 scripts/benchmark_science.py \
  --engine target/release/weave-science \
  --report ../weave-validation/science-benchmark.json \
  --sizes 1000 10000 --samples 3 --dimensions 8 --seed 1337
```

Use `python` and `weave-science.exe` on Windows; the validation guide provides
PowerShell commands. New runs create new evidence and should retain their own
host, source and binary identities. Inspect report `status`: benchmark budget
rejection is not a passing capacity measurement, even when the harness exits
normally. Individual operation timers exclude fixture generation and Python
decoding, while the overall elapsed time includes fixture/store setup and verification.
Filesystem caches are not flushed.

## Historical profiles

| Profile | Evidence | How its measurement differs |
|---|---|---|
| Protocol 0.3 public ring, 19 September 2026 | [Raw report](2026-09-19-protocol-0.3.json), details below | One process commits and queries a public ring; sizes count total nodes plus edges; no metadata/vectors/visibility partitioning |
| Protocol 0.11 native helper, 19 September 2026 | [Measurement guide](../PERFORMANCE_BASELINE.md), [raw report](../measurements/2026-09-19-native-baseline.json) | Warm in-process commit/read/navigation samples; read timings exclude final JSON serialization; resource observations cover the whole helper |
| Retained incremental selection fixture, date/revision not recorded | [Raw debug report](selection-local.json), [selection semantics](../INCREMENTAL_SELECTION.md) | Two nodes and 256 claims in memory, five correction samples; work counters and refresh cost, not a large-data throughput result |

Compare a new implementation against a reproduced matching workload before
claiming a speedup. Object/node counts, query semantics, visibility, metadata,
storage, build profile and serialization boundaries all matter. These reports
do not support a direct speedup ratio between the September ring and October
science profiles. The selection fixture's median incremental refresh was slower
than its full refresh; its improved membership counters are not an end-to-end
speedup claim.

### Historical protocol 0.3 public ring

The [raw measurements](2026-09-19-protocol-0.3.json) cover engine commit `938cde7629d5acb5b381b393cf67af8752a7f253`, built with `cargo build --release --locked -p weave-engine` using Rust 1.94.0. This is an experimental protocol 0.3 baseline, not a performance guarantee or full engine conformance result.

Each workload is a ring of public nodes and directed edges, with equal node and edge counts, one space, half-open valid time, no metadata, no adapters, no peer transport, and one visibility partition. Each of five samples starts a fresh CLI process and database, commits the graph, queries all valid objects, and serializes the result. The harness checks exact returned counts and complete coverage. Timing includes CLI startup, parsing, SQLite work, querying, and output; excludes compilation, input generation, and harness verification. Filesystem caches are not flushed.

| Total graph objects | Outcome | Median elapsed | Sample p95 | Maximum child RSS |
| --- | --- | --- | --- | --- |
| 10,000 | Passed, all five samples | 34.1 ms | 448.9 ms | 28.4 MiB |
| 100,000 | Passed, all five samples | 318.7 ms | 325.0 ms | 235.5 MiB |
| 1,000,000 | Rejected, all five samples | Not a capacity result | Not applicable | 19.9 MiB during rejection |

The million-object input is 77,444,603 bytes and is rejected by the documented 16 MiB CLI input limit before graph execution. No million-object capacity is claimed. The 10,000-object tail includes the first invocation; these five samples are too few to characterize production tail latency. Host OS, architecture, logical CPU count, each raw sample, output size, and rejection diagnostic are preserved in the JSON. Peak RSS is measured for each child via POSIX `wait4`.

To reproduce this historical profile, check out the recorded engine revision in
a separate checkout and build its release executable. Run the harness from a
checkout containing `scripts/root_benchmark.py`:

```sh
python3 scripts/root_benchmark.py \
  --engine /path/to/recorded-checkout/target/release/weave-engine \
  --revision 938cde7629d5acb5b381b393cf67af8752a7f253 \
  --output ../weave-validation/protocol-0.3-baseline.json
```

The supplied revision is a caller-verified label. This POSIX harness requires
`wait4`; it does not measure metadata fan-out, partitioned visibility, clustering
quality, adapter amplification, recovery or mobile energy. Those remain separate
acceptance topics under the original E14 roadmap.

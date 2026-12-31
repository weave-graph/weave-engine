# Weave local integration results, 1 January 2027

These are Linux x86-64 results from a cloud workspace with synthetic data,
not a hosted CI run or a release sign-off. There are **two test scopes**.
The second revision includes the first. Its extra tests are not a full
workspace rerun. The commit containing this note changes documentation only.

## Engine and service baseline: `3a7ee3eb37a54b8b6a3ee32c18a31cb1a0cb29b5`

| Check | Observed result |
| --- | --- |
| Rust workspace, locked, all features | 915 passed, 0 failed, 0 ignored; formatting and strict Clippy passed |
| Python client and science acceptance | 37 client tests; 17 scenarios with 196 native calls |
| [Phase A](../../scripts/check_phase_a_exit.py) | All 10 clauses across the fleet, hybrid and MCP fixtures; 5,000 units, 1,000 individual updates |
| [Phase B service scenario](../PHASE_B_EXIT.md) | 80 checks, including 20 hidden-data probe pairs, on one service with two teams and four agents |
| Generated isolation tests | 500 cases for each of 28 graph operators and 5 science analyses: 16,500 in total, plus 512 write cases |
| Native and WebAssembly golden cases | All 11 matched. Identical 53,635-byte result, protocol 1.3.0 |

**Phase A provenance.** The workspace restarted after the fleet fixture
passed. The two remaining release fixtures ran separately. Their actual
success markers were compared with the original harness requirements,
including the exact dataset and post-update head in all three outputs.
The original wrapper did not complete in one invocation. The initial import
covered 151,622 facts; the hybrid test used 11,078 embeddings.

- Dataset: `sha256:a39c56df346194581c486edf5344a1320bb8f661e54c87f2516293c66427c4f3`
- Head: `fact:sha256:a9790d9df89535d511eb0c00750275695f39e9d0904efcf14579b37c62000874`

For a fresh run, check out the baseline, use the [native checks](../../AGENTS.md#build-and-test)
and run the following in a disposable test environment. The compiler and
dependencies must match the checkout. The generated tier here is deliberately
smaller than the [full-count requirement](../PHASE_B_EXIT.md#independent-full-count-b2-gate).

```sh
set -e
python3 scripts/check_phase_a_exit.py --units 5000 --updates 1000 --report phase-a-exit.json
WEAVE_NI_CASES=500 cargo test --release --locked -p weave-engine --test noninterference -- --nocapture
WEAVE_NI_CASES=500 cargo test --release --locked -p weave-science --test noninterference -- --nocapture
```

## Combined experiments: `3438de96510d62ae725ceab44be027c369955994`

The [local ingestion connector](../HARDWARE_MODEL.md) is off by default.
Replaying all 24 updates after restarting caused no new revisions. Checks
included process exits before the write and after commit but before
acknowledgment, conflicting or missing records, and changed permissions.
The 256-record experiment is not a continuous ingestion service.

The [projection experiment](../benchmarks/README.md#bounded-projection-index-experiment)
is test-only. It recovered 56/80 exact hits in calibration and 221/320
on held-out queries. The reports reproduced exactly. It requires an
authorized exact snapshot first and does not demonstrate a speedup.
The production lookup remains exact.

The two packages passed 25 tests **together** (6 subscription, 9 retrieval,
6 connector, 4 import). The held-out run repeats one test with a different
query set; it is not a 26th unique test. The no-default-feature hardware
check, formatting, and focused strict Clippy also passed.

```sh
set -e
cargo test --locked --all-features -p weave-engine -p weave-hardware \
  --test change_subscription --test embedding_recall --test import --test connector
WEAVE_C5_PROJECTION_HOLDOUT=1 cargo test --locked --all-features -p weave-engine \
  --test embedding_recall projection::real_projection_recall_against_a4 -- --exact --nocapture
cargo check --locked --no-default-features -p weave-hardware --lib
```

Neither set of results establishes the 10,000-case-per-operator gate,
million-scale capacity, sustained ingestion, the full migration and
platform matrices, browser and fuzz qualification, or production readiness.
Full qualification must target the exact proposed release revision.

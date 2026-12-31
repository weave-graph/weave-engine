# Scoped dispatch and effect recovery

Current authorization uses the [constructor-installed operation clock](OPERATION_CLOCK.md); explicit native authority-time arguments were removed. Fact-time and scheduling data remain separate.

The Rust host API in `src/dispatch.rs` installs immutable versioned adapter manifests. Installation pins artifact/configuration identity, principal, graph/branch subscriptions, output grants, effect destinations, lease/retry limits and projection replay mode. It never loads executable code. A changed artifact/configuration requires a new adapter identity and checkpoint; automated state migrations and sandboxed execution remain open.

An adapter moves from installed to running, paused, draining or removed. Polling emits one authorized occurrence at a time with an opaque random lease and a stable replica source/event ID. Full snapshots must be visible to the installed principal before an envelope is delivered; private event counts and global offsets are not exposed. A private durable checkpoint skips unavailable scopes. This conservative whole-snapshot policy is not selective event aliasing or a remote capability protocol.

`complete_handler` commits graph commands, their events, a request-hash-bound processed receipt and the adapter checkpoint in one SQLite transaction. A nested program failure rolls everything back. Redelivery after commit returns the original result without another graph effect; changing commands for the same occurrence is a receipt conflict. Until explicit declassification exists, handler output objects must retain the installed principal's reader restriction. Leases fence stale workers after renewal. Failed deliveries use bounded attempts, exponential backoff with jitter and a durable dead letter requiring explicit replay. Draining accepts current completion without taking new work.

Effect requests persist authorized destination, payload and idempotency key. `begin_effect_dispatch` durably records `unknown` before returning control for I/O. A crash therefore never authorizes an automatic second dispatch. The trusted broker must explicitly reconcile confirmed/failed outcomes using destination evidence. Projection replay cannot request external effects. No arbitrary external transport executes inside this API, and no exactly-once guarantee for remote systems is claimed.

`examples/dispatch_probe.rs` is a host test driver. With the explicit `recovery-testing` build feature, `crash_before_commit` exits after graph/receipt/checkpoint writes but before the outer commit. `crash_after_commit` exits before acknowledgment. The normal library has no environment-triggered failpoints. Independent `scripts/root_dispatch.py` exercises process death before commit, after commit/before acknowledgment, lease renewal, duplicate receipts, request conflicts, lost intent acknowledgment and unknown effect recovery.

Remaining E05/E06 work includes fine-grained event schemas/transaction ordinals, causal loop budgets, durable timers, retention and lost-replay policies, concurrent runner isolation, signed capability revocation, automated adapter upgrades, and actual destination-specific effect adapters. The current bounded polling page/backpressure check does not bound total historical journal size; it conservatively suspends a consumer when a scanned page already exceeds its backlog limit.


Completed-handler receipt retries recheck the current event source scope and every cached query result's current identity, descriptor and source-proof authority. A handler may have read graphs unrelated to the event, so event authorization alone is insufficient. The check runs in the receipt transaction and shares the operation read budget; stored result text is bounded in SQL before allocation. Receipt replay never reruns graph writes or external effects.

## Experimental local change subscriptions (C2, #6)

The native `weave-engine` feature `change-subscriptions-experiment` is **off
by default**. It adds a trusted, synchronous Rust callback, not a background
worker, network service, public protocol or ingestion connector. Use a fresh
adapter ID per subscriber and branch. Installation is idempotent; changing
the reader or scope requires another ID. Do not mix this ID with handler,
actor or effect APIs, or open experimental stores with older builds.

```rust
use weave_engine::{Engine, HostContext, Result, SubscriptionScope};
use weave_contract::traversal::ChangeEntry;

fn start(engine: &Engine, host: &HostContext) -> Result<()> {
    engine.install_change_subscription("meter-audit", SubscriptionScope {
        graph_id: "meters".into(), branch_id: "main".into(),
    }, host)?;
    engine.set_adapter_state_for("meter-audit", "running", host)
}

fn tick(engine: &mut Engine, host: &HostContext,
        accept: impl FnOnce(&[ChangeEntry]) -> Result<()>) -> Result<()> {
    engine.push_changes_for("meter-audit", host, accept)
}
```

- **Host responsibilities.** Call `start` once, then drive `tick` repeatedly
  with the authenticated, fixed reader. Each tick examines a bounded outbox
  page and processes at most one matching occurrence. No callback does **not**
  mean caught up: the page might be unrelated, a lease outstanding, or an
  occurrence wholly hidden. Keep errors and pump diagnostics host-private.
  Invoke only a short, non-reentrant, local sink; it runs under the store's
  writer lock. Do not wait on a remote system or write back through Weave.
- **Contents.** Replay starts at the beginning of the retained local journal.
  Each local commit is compared to its parent (empty for a root) through the
  A3 `changes` implementation, not to today's head. A nonempty, complete set
  of authorized assertions, corrections and retractions is pushed in A3
  order. The sink never gets journal offsets, raw event or revision IDs as
  envelope metadata, lease tokens or empty callbacks. The original handler
  API still requires whole-graph visibility.
- **Authority.** The lease transaction checks the installed principal and Read
  permission. A separate write transaction checks them again, fences the
  lease and computes both authorized states at the handoff's trusted time.
  Retries recompute the entries rather than replaying a cached payload.
  A newly hidden difference is consumed privately; later grants do not
  backfill past a checkpoint. Start a new subscription for an authorized
  replay. This is a feed of graph commits, not of ACL changes.
- **At least once.** Return `Ok(())` only after durable acceptance. The cursor
  and removal of the pending lease commit together. Errors or interruption
  before that commit can cause redelivery after the 30-second lease; the
  receiver must tolerate duplicates. After 20 attempts, `E_DEAD_LETTER`
  blocks later work until the trusted operator resolves the failure and calls
  `replay_handler_dead_letter`. This is not exactly-once delivery.
- **Limits.** Local commits only. Imported acceptance events, unavailable
  history, incomplete A3 coverage and over-budget differences stop delivery
  rather than silently skipping a batch. No retention rebase, automatic
  scheduler, timing side-channel guarantee or throughput target. No store or
  wire format change. Phase B qualification and the rest of #6 remain open.

Reproduce the focused tests, including child-process exits before acceptance,
after durable acceptance but before checkpoint, and after checkpoint:

```sh
cargo test --locked -p weave-engine --features change-subscriptions-experiment --test change_subscription
```

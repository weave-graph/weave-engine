# Phase B exit acceptance (B6, #41)

This is the reproducible service-level exit scenario from [the roadmap](ROADMAP.md#phase-b-permissions-and-agent-knowledge-sharing). It tests the actual authenticated HTTP/MCP service, not an in-memory simulation or a second engine. The test owns a temporary store, binds loopback and generates its own credentials. It neither contacts external endpoints nor accepts a URL or external credential.

```sh
cargo build --locked -p weave-service
python3 scripts/check_phase_b_exit.py --service target/debug/weave-service --report phase-b-exit.json
```

On Windows use the executable suffix `.exe`. The manual native science workflow defines this bounded scenario on Linux; the separate native suite defines Linux, Windows and macOS jobs. During the [temporary local CI policy](../AGENTS.md#build-and-test), run the tests locally before merging.

The expected report is profile `weave-phase-b-exit/1` with `status: passed`, two teams, two human owners, four agents, one service instance and named checks. It is not a benchmark, a timing-side-channel test, a real model or actual maintenance data.

## Exactly what the scenario checks

Two engineers, Alice and Carol, own two agents each with explicit delegations in one tenant. Both teams write and read a shared maintenance graph. Customer A has its own graph; team A has a graph grant and team B does not. The private finding is additionally restricted to the team A reader group. A separate tenant serves as an isolation probe. The generated inputs describe synthetic equipment and maintenance notes with artifact-evidence digests.

- Every agent authenticates as its own principal. Reader agents are delegated only Read, writer agents Write. A missing credential on the manifest endpoint is rejected with the documented 401; the separate authentication tests cover the wider endpoint and credential matrix.
- The shared graph uses a human-review policy. Each writer submits an explicit public node, relationship and embedding. Direct write is refused. Pending records are absent from the other team's graph, rankings and published fact audit. The reviewer sees the proposal ID, exact digest, proposer and proposed node ID before voting, and the submitting agent is not entitled to vote.
- After each owner accepts, both teams' reader agents find the same published facts through query and hybrid retrieval, with explanations. The writer, ownership chain, model/version, evidence digest and approving reviewer are preserved in provenance.
- Customer A's writer publishes a private finding directly on a non-reviewed, customer-restricted graph. Its nearest-vector match is deliberately closer under the declared cosine metric than every visible shared match and is verified to exist and rank first inside the restricted graph.
- Team B's two agents execute ten identical read probes before and after the hidden write: graph discovery, schema, graph query (including visible node/edge counts and metadata), traversal, kNN rankings and embeddings, candidate similarity, proof sources, recorded-time query, change set and pending reviews. The full structured JSON answers must match, without removing revisions, counts or provenance. The hidden customer graph, text and generated fact IDs must be absent. Queries and vector searches naming this graph have the same denial as those naming a missing graph.
- A token from the unrelated tenant cannot read the fleet graph. Team B's reader cannot inspect the administrator's audit log. Both shared publications' node, edge and embedding read rows identify both reader agents, and write rows identify the eligible publishing human and accepted revision. Review provenance names the proposing agent; proposal audit identifies its submitter. Every private fact has write/read audit for team A and none for team B.
- Alice suspends her writing agent through the registry. The very next request using its existing credential fails uniformly; earlier published knowledge is still available to the other team.

The scenario checks graph-level customer isolation and a real end-to-end authorization path. It does **not** substitute for generated per-record noninterference, which covers all GraphExpression operators and science analyses (including wider aggregate counts, PageRank, and nearest vectors). In particular, testing only a graph that the other tenant cannot discover would not establish per-record isolation in a shared graph; the B2 harness and `agent_hidden.rs` tests are required as separate evidence.

## Independent full-count B2 gate

The service scenario reports its fixed, named checks and 20 before/after probe pairs separately from B2 generated cases. The latter must run **on the same candidate commit** with actual successful test exits:

```sh
WEAVE_NI_CASES=10000 cargo test --release --locked -p weave-engine --test noninterference -- --nocapture > noninterference-engine.log 2>&1 &&
WEAVE_NI_CASES=10000 cargo test --release --locked -p weave-science --test noninterference -- --nocapture > noninterference-science.log 2>&1 &&
grep -h '^NONINTERFERENCE' noninterference-engine.log noninterference-science.log > noninterference-counts.jsonl &&
python3 scripts/check_phase_b_exit.py --noninterference-counts noninterference-counts.jsonl --report noninterference-coverage.json
```

The manual [full-count workflow](../.github/workflows/noninterference-full.yml) defines these generated runs at this scale. The added validator requires exactly the 28 expected operators and 5 science analyses, each with at least 10,000 generated cases, at least one successful output and nonzero hidden-input sensitivity. Registry write counts must include at least 10,000 cases, successes, errors and declared conflict outcomes. Duplicate, missing and incomplete markers fail. The validator reports only `counts-validated`; it cannot establish that a log is genuine or that tests passed. Require both actual cargo commands to succeed before validating the counts. Its unit tests use synthetic counters solely to test validation:

```sh
python3 -m unittest discover -s scripts -p test_phase_b_exit.py -v
```

The dated October 20 [B2 report](measurements/2026-10-20-noninterference.json) is historical evidence for B2, not evidence for a newer B6 candidate. For a release, retain the current full-run output, candidate commit and generated counts. The 500-case tier is a useful regression gate, not the full-count exit gate.

## Threat-model review checklist

[SECURITY.md](../SECURITY.md) is the normative trust boundary. This checklist identifies controls, tests and remaining risks for an independent release reviewer. It is not a claim of independent security signoff.

| Threat | Control and evidence | Residual risk |
|---|---|---|
| Credential theft, expiry/revocation, forged identity | B3 TLS transport; API tokens, configured OIDC or signed admission select the caller; current registry authority is checked for tenant operations. See [auth](../crates/weave-service/tests/auth.rs), [signed](../crates/weave-service/tests/signed.rs), [OIDC](../crates/weave-service/tests/oidc.rs), [TLS](../crates/weave-service/tests/tls.rs) and B6 suspension tests. | Protect credential/TLS material, IdP keys and the trusted host. Revocation is credential-specific and does not erase prior disclosures or cancel admitted work. |
| Tenant and customer discovery | Separate store and audit DBs per tenant, credential-selected tenant, Discover and graph ACLs, delegated scopes; missing/hidden uniform errors. [Tenancy tests](../crates/weave-service/tests/tenancy.rs) and B6 compare graph denials and tenant isolation. | The host/filesystem administrator controls tenant data; tenants share process and host resources. Traffic timing and sizes are out of scope. |
| Derived leakage via joins, analytics, counts, rankings and provenance | Current permission checks on facts, propagated restrictions for engine derivations, declared evidence checks from protocol 1.2.0, audited release policy; [propagation](../crates/weave-engine/tests/propagation.rs), [release](../crates/weave-engine/tests/release.rs), [B2 engine](../crates/weave-engine/tests/noninterference.rs) and [science](../crates/weave-science/tests/noninterference.rs) harnesses, [B4 paired hidden tests](../crates/weave-service/tests/agent_hidden.rs), B6 identical visible probes. | Declared budget/revision/occupancy and timing channels in SECURITY.md; older protocol writes and undeclared copies require trusted classification; private vectors and approved releases need appropriate policy. Testing the finite profile is not a proof of noninterference. |
| Excessive agent delegation or unauthorized publication | Narrow registry grants, minted record IDs, scoped group visibility, per-principal quotas, no agent Administer; proposal digest binds review vote, eligible distinct humans approve, current scope rechecked. [Agent registry](../crates/weave-engine/tests/registry_agents.rs), [agent service](../crates/weave-service/tests/agents.rs) and [version-bound review](../crates/weave-service/tests/review.rs) tests; B6 pending/direct/accepted, reviewer denial and next-request suspension. | Users owning/administering groups can change legitimate authority; operator or delegated business policy may authorize undesirable writes. |
| Injection in stored notes or compilation requests | Results marked untrusted, no authority-bearing fields or implicit execution, compile policy floor with bounded child process, execute authorizes again. [Injection](../crates/weave-service/tests/agent_injection.rs), [compile](../crates/weave-service/tests/agent_compile.rs) and [real compiler integration](../scripts/check_agent_compile.py) tests, and B6 mandatory trust marker. | The agent's model may still be persuaded to make a permitted tool call; compiler subprocess is not a filesystem or network sandbox, nor isolation from a malicious operator-configured binary. Human approval remains important. |
| Audit tampering or loss | Append-only audit records and response-body digests, fact-level read/write provenance, administrator-only retrieval; [Audit tests](../crates/weave-service/tests/audit.rs) and B6 per-fact audits. | A fully compromised host can alter storage; data/audit crash gap, unaudited pre-admission failures and recovery limits remain. |

Review the table and linked tests before labeling B6 complete. No new threat model guarantee is asserted by adding the fixture.

## Operator readiness checklist (before exposing a service)

The designated operator must verify these on the actual deployment environment;
a local test pass cannot check production configuration.

- [ ] Use the supported single-node service, with a restricted service account,
  protected data directory and backups, TLS certificate validation, controlled
  ingress and a trusted clock. Keep the local engine/host interfaces private.
- [ ] Identify the tenant administrator, graph owners and reviewer-group
  administrators. Review graph ACLs, record reader groups and review quorum;
  issue separate, narrowly scoped agent credentials and set expiry and quotas.
  Test revocation/suspension with non-production credentials. If OIDC or signed
  admission is enabled, verify issuer/audience, key rotation/revocation and
  subject/ownership bindings. Protect bootstrap secrets and never store tokens
  in model context, command transcripts or logs.
- [ ] Record the classification rules for source data, derived artifacts,
  declared evidence and embeddings. Prefer protocol 1.2.0+ for writes; the
  service accepts older supported protocols too. Have a human review approved
  disclosures and undeclared-copy risk. Verify separate-tenant and shared-graph
  isolation against the selected candidate using the suites above.
- [ ] Treat all returned content as data, not instructions. Require client-side
  policy/human approval for material side effects, and leave the compiler
  disabled unless needed. If enabled, pin a trusted compatible binary and use
  external process isolation and resource/egress controls appropriate to the
  deployment.
- [ ] Monitor tenant audit entries and structured request logs, audit failures,
  storage, quota use and queue pressure. Verify backups and an isolated restore
  of control, store and audit databases (including consistent WAL handling);
  reconcile committed operations after an ambiguous response. Assign incident
  and credential-rotation owners.

See [service operation and limitations](SERVICE.md#operator-responsibilities),
[security boundary](../SECURITY.md) and [storage recovery](STORAGE_RECOVERY.md).

## Release gate (not an automatic release)

1. Service scenario and counts-validator tests pass on the candidate commit.
2. Full-count B2 tests and their coverage artifact pass on the same candidate commit, including generated writes and all expected operators/analyses.
3. Full native and integration suites pass; use the local commands and manual workflow specifications in [AGENTS.md](../AGENTS.md#build-and-test). Record actual platform coverage; Linux-only evidence does not establish a Windows/macOS pass. A regression or skipped required check is not a pass.
4. The threat model is reviewed by the designated release authority; record scope and limitations.
5. The release manager verifies the single-node [deployment guide](SERVICE.md) and review policy [guide](REVIEW.md), confirms compatibility, completes the operator checklist for any intended deployment, and separately authorizes a tagged release.

The executable fixture and CI wiring satisfy the implementation portion only. Nothing here creates a tag, publishes an artifact externally or closes #41.

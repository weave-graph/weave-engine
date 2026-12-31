# Phase B exit acceptance (B6, #41)

This is the reproducible service-level exit scenario from [the roadmap](ROADMAP.md#phase-b-permissions-and-agent-knowledge-sharing). It tests the actual authenticated HTTP/MCP service, not an in-memory simulation or a second engine. The test owns a temporary store, binds loopback and generates its own credentials. It neither contacts external endpoints nor accepts a URL or external credential.

```sh
cargo build --locked -p weave-service
python3 scripts/check_phase_b_exit.py --service target/debug/weave-service --report phase-b-exit.json
```

On Windows use the executable suffix `.exe`. The CI job runs this bounded scenario on Linux; the separate native suite covers Windows and macOS.

The expected report is profile `weave-phase-b-exit/1` with `status: passed`, two teams, two human owners, four agents, one service instance and named checks. It is not a benchmark, a timing-side-channel test, a real model or actual maintenance data.

## Exactly what the scenario checks

Two engineers, Alice and Carol, own two agents each with explicit delegations in one tenant. Both teams write and read a shared maintenance graph. Customer A has its own graph, readable and writable only to authorized actors in team A. A separate tenant serves as an isolation probe. The generated inputs describe synthetic equipment and maintenance notes with artifact-evidence digests.

- Every agent authenticates as its own principal. Reader agents are delegated only Read, writer agents Write. A missing credential is uniformly rejected.
- The shared graph uses a human-review policy. Each writer submits an explicit public node, relationship and embedding. Direct write is refused. Pending records are absent from the other team's graph, rankings and published fact audit. The reviewer inspects the exact digest and proposal content, and the submitting agent is not entitled to vote.
- After each owner accepts, both teams' reader agents find the same published facts through query and hybrid retrieval, with explanations. The writer, ownership chain, model/version, evidence digest and approving reviewer are preserved in provenance.
- Customer A's writer publishes a private finding directly on a non-reviewed, customer-restricted graph. Its nearest-vector match is deliberately closer under the declared cosine metric than every visible shared match and is verified to exist and rank first inside the restricted graph.
- Team B's two agents execute ten identical read probes before and after the hidden write: graph discovery, schema, graph query (including visible node/edge counts and metadata), traversal, kNN rankings and embeddings, candidate similarity, proof sources, recorded-time query, change set and pending reviews. The full structured JSON answers must match, without removing revisions, counts or provenance. The hidden customer graph, text and generated fact IDs must be absent. Queries and vector searches naming this graph have the same denial as those naming a missing graph.
- A token from the unrelated tenant cannot read the fleet graph. Neither agent can inspect the administrator's audit log. Both shared publications' node, edge and embedding read rows identify both reader agents, and write rows identify the eligible publishing human and accepted revision. Review provenance names the proposing agent; proposal audit identifies its submitter. Every private fact has write/read audit for team A and none for team B.
- Alice suspends her writing agent through the registry. The very next request using its existing credential fails uniformly; earlier published knowledge is still available to the other team.

The scenario checks graph-level customer isolation and a real end-to-end authorization path. It does **not** substitute for generated per-record noninterference, which covers all GraphExpression operators and science analyses (including wider aggregate counts, PageRank, and nearest vectors). In particular, testing only a graph that the other tenant cannot discover would not establish per-record isolation in a shared graph; the B2 harness and `agent_hidden.rs` tests are required as separate evidence.

## Independent full-count B2 gate

The service scenario reports its fixed, named checks and 20 before/after probe pairs separately from B2 generated cases. The latter must run **on the same candidate commit** with actual successful test exits:

```sh
WEAVE_NI_CASES=10000 cargo test --release --locked -p weave-engine --test noninterference -- --nocapture > noninterference-engine.log 2>&1
WEAVE_NI_CASES=10000 cargo test --release --locked -p weave-science --test noninterference -- --nocapture > noninterference-science.log 2>&1
grep -h '^NONINTERFERENCE' noninterference-engine.log noninterference-science.log > noninterference-counts.jsonl
python3 scripts/check_phase_b_exit.py --noninterference-counts noninterference-counts.jsonl --report noninterference-coverage.json
```

The existing nightly workflow runs the generated tests at this scale. The added validator requires exactly the 28 expected operators and 5 science analyses, each with at least 10,000 generated cases, at least one successful output and nonzero hidden-input sensitivity. Registry write counts must include at least 10,000 cases, successes, errors and declared conflict outcomes. Duplicate, missing and incomplete markers fail. The validator reports only `counts-validated`; it cannot establish that a log is genuine or that tests passed. CI must require the actual cargo commands to succeed. Its unit tests use synthetic counters solely to test validation:

```sh
python3 -m unittest discover -s scripts -p test_phase_b_exit.py -v
```

The dated October 20 [B2 report](measurements/2026-10-20-noninterference.json) is historical evidence for B2, not evidence for a newer B6 candidate. For a release, retain the current full-run output, CI commit and generated counts. The 500-case PR tier is a useful regression gate, not the nightly-scale exit gate.

## Threat-model review checklist

[SECURITY.md](../SECURITY.md) is the normative trust boundary. This checklist identifies controls, tests and remaining risks for an independent release reviewer. It is not a claim of independent security signoff.

| Threat | Control and evidence | Residual risk |
|---|---|---|
| Credential theft, expiry/revocation, forged identity | B3 TLS bearer or signed-admission boundaries; credentials map tenant/principal, current registry on every request; uniform 401. See service authentication, signed, OIDC, TLS and B6 suspension tests. | Protect token/key material, TLS keys, external IdP and trusted host; a captured valid credential retains its authority until revoked/expired. |
| Tenant and customer discovery | One DB per tenant, token-selected tenant, Discover and graph ACLs, delegated scopes; missing/hidden uniform errors. B6 compares both customer graph denials and a separate tenant probe. | Host/filesystem administrator can read tenant data; traffic timing and sizes are out of scope. |
| Derived leakage via joins, analytics, counts, rankings and provenance | Current permission checks on facts, evidence restrictions through all derivations, explicit audited release policy; generated B2 harness at full scale, B4 paired hidden tests, B6 identical visible probe output. | Declared budget/revision/occupancy and timing channels in SECURITY.md; private vectors and approved releases need appropriate policy. Testing the finite profile is not a proof of noninterference. |
| Excessive agent delegation or unauthorized publication | Narrow registry grants, minted record IDs, scoped group visibility, per-principal quotas, no agent Administer; proposal digest binds review vote, eligible distinct humans approve, current scope rechecked. B4/B5 tests, B6 pending/direct/accepted, reviewer denial and next-request suspension. | Users owning/administering groups can change legitimate authority; operator or delegated business policy may authorize undesirable writes. |
| Injection in stored notes or compilation requests | Results marked untrusted, no authority-bearing fields or implicit execution, compile policy floor with bounded child process, execute authorizes again. B4 injection/compile tests and B6 mandatory marker. | The agent's model may still be persuaded to make a permitted tool call; compiler subprocess is not isolation from a malicious operator-configured binary. Human approval remains important. |
| Audit tampering or loss | Append-only audit records and response-body digests, fact-level read/write provenance, administrator-only retrieval; B3 audit tests and B6 per-fact audits. | A fully compromised host can alter storage; snapshot/audit crash gap and recovery limits in SECURITY.md remain. |

Review the table and linked tests before labeling B6 complete. No new threat model guarantee is asserted by adding the fixture.

## Release gate (not an automatic release)

1. Service scenario and counts-validator tests pass on the candidate commit.
2. Full nightly B2 tests and their coverage artifact pass on the same candidate commit, including generated writes and all expected operators/analyses.
3. Full native and integration CI passes. A Windows/Linux/macOS regression or skipped check is not a pass.
4. The threat model is reviewed by the designated release authority; record scope and limitations.
5. The release manager verifies the single-node [deployment guide](SERVICE.md) and review policy [guide](REVIEW.md), confirms compatibility and authorizes a tagged release.

The executable fixture and CI wiring satisfy the implementation portion only. Nothing here creates a tag, publishes an artifact externally or closes #41.

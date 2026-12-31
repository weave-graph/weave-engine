#!/usr/bin/env python3
"""B6 (#41): two teams, four agents, one real B3 service.

The localhost fixture owns its temporary store and generates all credentials.
No service endpoint or credential can be supplied. The separate B2 nightly
test emits per-operator counts; this script never pretends that the small
service scenario covers those generated cases.
"""
import argparse
import hashlib
import itertools
import json
from pathlib import Path
import socket
import subprocess
import tempfile
import time
import urllib.error
import urllib.request

GRAPH = "shared-maintenance"
CUSTOMER = "customer-a"
ABSENT = "nonexistent"
SPACE = {"id": "maintenance-embeddings", "revision": "1"}
METHOD = {"kind": "model", "model": "fixture-extractor", "version": "1"}
PRIVATE = "CUSTOMER_A_PRIVATE_VIBRATION_997"


def require(condition, message):
    if not condition:
        raise AssertionError(message)


def main(service):
    checks = []

    def check(name, condition):
        require(condition, name)
        checks.append(name)

    ids = itertools.count(1)
    with tempfile.TemporaryDirectory(prefix="weave-phase-b-") as directory:
        data = Path(directory) / "data"

        def create_tenant(tenant):
            result = subprocess.run(
                [str(service), "tenant", "create", "--data", str(data),
                 "--tenant", tenant, "--admin", "root"],
                capture_output=True, check=True, timeout=30)
            return json.loads(result.stdout)["token"]["token"]

        root = create_tenant("fleet")
        isolated = create_tenant("isolated")
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        base = f"http://127.0.0.1:{port}"
        # Never route a loopback credential through the environment's proxy.
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        server = subprocess.Popen(
            [str(service), "serve", "--data", str(data), "--listen",
             f"127.0.0.1:{port}", "--plaintext-loopback"],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

        def http(method, path, token, body=None, expected=200):
            headers = {"Accept": "application/json, text/event-stream",
                       "Content-Type": "application/json"}
            if token is not None:
                headers["Authorization"] = "Bearer " + token
            req = urllib.request.Request(base + path, method=method, headers=headers,
                                         data=None if body is None else json.dumps(body).encode())
            try:
                with opener.open(req, timeout=10) as result:
                    status, payload = result.status, json.loads(result.read() or b"null")
            except urllib.error.HTTPError as error:
                status, payload = error.code, json.loads(error.read() or b"null")
            allowed = (expected,) if isinstance(expected, int) else expected
            require(status in allowed, f"{method} {path}: expected {allowed}, got {status}")
            return payload

        def post(path, token, body, expected=200):
            return http("POST", path, token, body, expected)

        def token(issuer, principal):
            return post("/v1/tokens", issuer, {"principal": principal}, 201)["token"]

        def registry(issuer, changes):
            return post("/v1/registry", issuer, {"changes": changes})

        def mcp(credential, name, args, *, error=None):
            identifier = next(ids)
            response = post("/v1/mcp", credential, {
                "jsonrpc": "2.0", "id": identifier, "method": "tools/call",
                "params": {"name": name, "arguments": args}})
            require(response["id"] == identifier, "MCP response ID mismatch")
            result = response["result"]
            content = result["structuredContent"]
            require(content["trust"] == "untrusted_data", "MCP trust boundary missing")
            if error is not None:
                require(result["isError"] and content["error"]["code"] == error,
                        f"{name}: wrong denial code")
                return content["error"]
            require(not result["isError"], f"{name}: {content.get('error', {}).get('code')}")
            return content["result"]

        def mcp_error(credential, name, args):
            identifier = next(ids)
            response = post("/v1/mcp", credential, {
                "jsonrpc": "2.0", "id": identifier, "method": "tools/call",
                "params": {"name": name, "arguments": args}})
            require(response["id"] == identifier and response["result"]["isError"],
                    f"{name}: expected scoped denial")
            content = response["result"]["structuredContent"]
            require(content["trust"] == "untrusted_data", "MCP denial trust marker")
            return content["error"]

        def result(value):
            return value["results"][0]["result"]

        def query(credential, graph=GRAPH):
            return result(mcp(credential, "query", {"graph_id": graph}))

        def node_ids(credential, graph=GRAPH):
            return {node["id"] for node in query(credential, graph)["graph"]["nodes"]}

        def write_seed(graph):
            node, vector = post("/v1/ids", root, {"count": 2})["ids"]
            facts = [
                {"kind": "embedding_space", **SPACE, "encoder": "fixture",
                 "encoder_version": "1", "preprocessing": "none",
                 "dimensions": 3, "metric": "cosine_distance"},
                {"kind": "node", "id": node, "entity_id": node, "space_id": "unit",
                 "properties": {"serial": "U-007", "note": "routine inspection"}},
                {"kind": "embedding", "id": vector, "space": SPACE,
                 "subject": {"kind": "node", "node_id": node},
                 "vector": [0.0, 0.0, 1.0], "valid_time": {"start": 0}},
            ]
            post("/v1/execute", root, {"version": "1.3.0", "commands": [{
                "op": "write", "graph_id": graph,
                "changes": [{"change": "assert", "fact": fact} for fact in facts]}]})
            return node

        def claim(graph, unit, text, vector, visibility):
            digest = "sha256:" + hashlib.sha256(text.encode()).hexdigest()
            return {"graph_id": graph, "visibility": visibility,
                    "provenance": {"method": METHOD, "source": "synthetic maintenance log",
                                   "evidence": [{"kind": "artifact", "uri": "doc://fixture/" + digest[7:],
                                                 "digest": digest}]},
                    "facts": [
                        {"kind": "node", "ref": "finding", "space_id": "finding",
                         "properties": {"text": text}},
                        {"kind": "edge", "predicate": "maint:about", "from": {"ref": "finding"},
                         "to": unit, "valid_time": {"start": 0}},
                        {"kind": "embedding", "space": SPACE,
                         "subject": {"kind": "node", "ref": "finding"},
                         "vector": vector, "valid_time": {"start": 0}}]}

        def nearest(graph=GRAPH):
            return {"kind": "nearest", "graph_id": graph, "space": SPACE,
                    "query": {"kind": "vector", "vector": [1.0, 0.0, 0.0]}, "k": 10}

        def facts_audit(graph, fact_id):
            return http("GET", f"/v1/audit/facts?graph_id={graph}&fact_id={fact_id}&limit=1000",
                        root)["accesses"]

        try:
            for _ in range(200):
                require(server.poll() is None, "service exited during startup")
                try:
                    health = http("GET", "/v1/health", root)
                    break
                except OSError:
                    time.sleep(.025)
            else:
                raise RuntimeError("service startup timeout")
            check("real-service-protocol", health["protocol"] == "1.3.0")
            check("uniform-missing-credential",
                  http("GET", "/v1/manifest", None, expected=401)["error"]["code"]
                  == "E_UNAUTHENTICATED")
            for graph in (GRAPH, CUSTOMER):
                post("/v1/graphs", root, {"graph_id": graph}, 201)
            registry(root, [
                {"change": "add_principal", "id": "alice", "kind": "user"},
                {"change": "add_principal", "id": "carol", "kind": "user"},
                {"change": "add_principal", "id": "team-a", "kind": "group"},
                {"change": "add_principal", "id": "team-b", "kind": "group"},
                {"change": "add_member", "group": "team-a", "member": "alice"},
                {"change": "add_member", "group": "team-b", "member": "carol"},
                *[{"change": "grant", "graph_id": GRAPH, "subject": group,
                   "permission": "write"} for group in ("team-a", "team-b")],
                {"change": "grant", "graph_id": CUSTOMER, "subject": "team-a",
                 "permission": "write"},
            ])
            public_unit, private_unit = write_seed(GRAPH), write_seed(CUSTOMER)
            owners = {person: token(root, person) for person in ("alice", "carol")}
            credentials = {}
            for person, team in (("alice", "a"), ("carol", "b")):
                for role, permission in (("writer", "write"), ("reader", "read")):
                    agent = f"{team}-{role}"
                    scopes = [{"graph_id": GRAPH, "permission": permission}]
                    if team == "a":
                        scopes.append({"graph_id": CUSTOMER, "permission": permission})
                    registry(owners[person], [{
                        "change": "add_agent", "id": agent, "owner": person,
                        "delegation": {"scopes": scopes, "exercise": {"kind": "owner_all"},
                                       "may_delegate": False}}])
                    credentials[agent] = token(owners[person], agent)
                    identity = http("GET", "/v1/whoami", credentials[agent])
                    check(f"identity-{agent}", identity["principal"] == agent)
            def agent(team, role):
                return credentials[f"{team}-{role}"]

            policy = post("/v1/review", root, {"action": "set_policy", "graph_id": GRAPH,
                "expected_revision": 0,
                "mode": {"kind": "reviewed", "reviewers": ["alice", "carol"], "threshold": 1}})
            check("review-policy-applied", policy["outcome"] == "applied")
            published = {}
            for team, person, other, vector in [
                    ("a", "alice", "b", [1.0, .1, 0.0]),
                    ("b", "carol", "a", [.1, 1.0, 0.0])]:
                writer = agent(team, "writer")
                name = f"synthetic team {team} maintenance finding"
                args = claim(GRAPH, public_unit, name, vector, {"public": True})
                mcp(writer, "assert_fact", args, error="E_REVIEW_REQUIRED")
                submission = mcp(writer, "propose", {"kind": "assert", **args})
                node = submission["facts"][0]["id"]
                edge = submission["facts"][1]["id"]
                embedding = submission["facts"][2]["id"]
                receipt = submission["proposal"]
                ballot = {"proposal_id": receipt["proposal_id"], "digest": receipt["digest"]}
                pending_rank = result(mcp(agent(other, "reader"), "hybrid_search", nearest()))
                check(f"pending-not-published-{team}",
                      node not in node_ids(agent(other, "reader"))
                      and node not in [n["subject"]["node_id"] for n in pending_rank["neighbors"]]
                      and all(not facts_audit(GRAPH, fact) for fact in (node, edge, embedding)))
                pending = mcp(owners[person], "pending", {"graph_id": GRAPH})["proposals"]
                check(f"review-exact-version-{team}", any(
                    row["id"] == receipt["proposal_id"] and row["digest"] == receipt["digest"]
                    and row["proposer"] == f"{team}-writer"
                    and row["content"]["changes"][0]["fact"]["id"] == node for row in pending))
                mcp(writer, "accept", ballot, error="E_FORBIDDEN")
                accepted = mcp(owners[person], "accept", ballot)
                check(f"publication-{team}", accepted["status"] == "accepted")
                for reader_team in (team, other):
                    read = agent(reader_team, "reader")
                    check(f"cross-team-read-{team}-by-{reader_team}", node in node_ids(read))
                    search = result(mcp(read, "hybrid_search", nearest()))
                    check(f"cross-team-vector-{team}-by-{reader_team}",
                          node in [n["subject"]["node_id"] for n in search["neighbors"]])
                    proof = result(mcp(read, "explain", {"input": {
                        "kind": "query", "query": {"graph_id": GRAPH}}}))
                    entries = [p["provenance"] for p in
                               proof["fact_provenance"] + search["fact_provenance"]
                               if p["fact"].get("node_id") == node
                               or p["fact"].get("assertion_id") == edge
                               or p["fact"].get("embedding_id") == embedding]
                    check(f"review-provenance-{team}-by-{reader_team}",
                          len(entries) == 3 and all(
                            provenance["writer"] == f"{team}-writer"
                            and provenance["on_behalf_of"] == [person]
                            and provenance["method"] == METHOD
                            and provenance["evidence"][0]["digest"] == args["provenance"]["evidence"][0]["digest"]
                            and provenance["review"]["proposal_id"] == receipt["proposal_id"]
                            and provenance["review"]["reviewers"] == [person] for provenance in entries))
                published[team] = (node, edge, embedding, person, accepted["decision"]["revision"])

            timestamp = int(time.time() * 1000)
            probes = [
                ("schema", "describe_schema", {}),
                ("shared-schema", "describe_schema", {"graph_id": GRAPH}),
                ("query-counts", "query", {"graph_id": GRAPH, "include_metadata": True}),
                ("neighborhood", "expand", {"graph_id": GRAPH, "seeds": [public_unit], "hops": 2,
                                            "direction": "both"}),
                ("rankings-embeddings", "hybrid_search", nearest()),
                ("similarity-candidates", "hybrid_search", {"kind": "similar_candidates",
                    "graph_id": GRAPH, "space": SPACE, "k": 5}),
                ("source-explanations", "explain", {"input": {"kind": "query",
                                                               "query": {"graph_id": GRAPH}}}),
                ("as-of", "as_of", {"unix_millis": timestamp, "query": {"graph_id": GRAPH}}),
                ("what-changed", "what_changed", {"graph_id": GRAPH,
                    "from": {"kind": "as_of", "unix_millis": 0}}),
                ("pending", "pending", {"graph_id": GRAPH}),
            ]
            def observe(credential):
                return {label: mcp(credential, name, args) for label, name, args in probes}

            observers = [agent("b", "writer"), agent("b", "reader")]
            baseline = [observe(credential) for credential in observers]
            # Deliberately separate customer graph, with a vector that would win
            # the shared nearest query if it could influence the result.
            hidden = claim(CUSTOMER, private_unit, PRIVATE, [1.0, 0.0, 0.0],
                           {"reader_groups": ["team-a"]})
            secret = mcp(agent("a", "writer"), "assert_fact", hidden)
            hidden_id, hidden_edge, hidden_embedding = [f["id"] for f in secret["facts"]]
            check("customer-direct-publication", hidden_id in node_ids(agent("a", "reader"), CUSTOMER))
            private_rank = result(mcp(agent("a", "reader"), "hybrid_search", nearest(CUSTOMER)))
            check("customer-vector-exists", private_rank["neighbors"][0]["subject"]["node_id"] == hidden_id)
            check("customer-vector-would-outrank-visible", all(
                private_rank["neighbors"][0]["score"] <
                result(snapshot["rankings-embeddings"])["neighbors"][0]["score"]
                for snapshot in baseline))
            for i, credential in enumerate(observers):
                actual = observe(credential)
                for label in actual:
                    check(f"hidden-noninterference-b{i}-{label}", actual[label] == baseline[i][label])
                serialized = json.dumps(actual)
                check(f"hidden-identifiers-absent-b{i}", all(
                    value not in serialized for value in (PRIVATE, CUSTOMER, hidden_id, hidden_edge,
                                                          hidden_embedding, private_unit)))
                check(f"hidden-graph-equals-missing-b{i}", mcp_error(credential, "query",
                    {"graph_id": CUSTOMER}) == mcp_error(credential, "query", {"graph_id": ABSENT}))
                check(f"hidden-search-equals-missing-b{i}",
                      mcp_error(credential, "hybrid_search", nearest(CUSTOMER))
                      == mcp_error(credential, "hybrid_search", nearest(ABSENT)))

            # An unrelated tenant token cannot address the fleet graph.
            check("tenant-isolation", mcp_error(isolated, "query", {"graph_id": GRAPH}) ==
                  mcp_error(isolated, "query", {"graph_id": ABSENT}))
            for team, (node, edge, embedding, person, revision) in published.items():
                for kind, fact_id in zip(("node", "edge", "embedding"), (node, edge, embedding)):
                    accesses = facts_audit(GRAPH, fact_id)
                    check(f"published-audit-write-{team}-{kind}", any(
                        a["access"] == "write" and a["principal"] == person and a["revision"] == revision
                        for a in accesses))
                    check(f"published-audit-read-{team}-{kind}", {"a-reader", "b-reader"} <= {
                        a["principal"] for a in accesses if a["access"] == "read"})
            mcp(agent("a", "reader"), "explain", {"input": {
                "kind": "query", "query": {"graph_id": CUSTOMER}}})
            for kind, fact_id in zip(("node", "edge", "embedding"),
                                     (hidden_id, hidden_edge, hidden_embedding)):
                rows = facts_audit(CUSTOMER, fact_id)
                check(f"private-audit-write-{kind}", any(
                    row["access"] == "write" and row["principal"] == "a-writer" for row in rows))
                check(f"private-audit-read-{kind}", any(
                    row["access"] == "read" and row["principal"] == "a-reader" for row in rows))
                check(f"private-audit-no-cross-team-read-{kind}", all(
                    not row["principal"].startswith("b-") for row in rows))
            check("agent-cannot-access-audit", http("GET", "/v1/audit", agent("b", "reader"),
                                                  expected=403)["error"]["code"] == "E_FORBIDDEN")
            entries = http("GET", "/v1/audit?limit=1000", root)["entries"]
            check("proposal-audit", all(any(
                e["operation"] == "mcp.propose" and e["principal"] == principal
                and e["outcome"] == "ok" for e in entries)
                for principal in ("a-writer", "b-writer")))

            # Existing credential is invalid on its very next request.
            registry(owners["alice"], [{"change": "set_status", "id": "a-writer",
                                         "status": "suspended"}])
            denied = post("/v1/mcp", agent("a", "writer"), {"jsonrpc": "2.0", "id": 99,
                "method": "tools/call", "params": {"name": "query",
                                                   "arguments": {"graph_id": GRAPH}}}, 401)
            check("revocation-next-request", denied["error"]["code"] == "E_UNAUTHENTICATED")
            check("revocation-preserves-published-history", published["a"][0] in
                  node_ids(agent("b", "reader")))
        finally:
            server.terminate()
            try:
                server.wait(timeout=10)
            except subprocess.TimeoutExpired:
                server.kill()
                server.wait()
    return {"profile": "weave-phase-b-exit/1", "status": "passed",
            "teams": 2, "humans": 2, "agents": 4, "service_instances": 1,
            "checks": len(checks), "hidden_service_probe_pairs": len(probes) * len(observers),
            "checks_run": checks, "b2_generated_cases": "separate nightly gate; not run here"}


# Fixed expected coverage for the current B2 harness. An added operator or
# analysis must update this list instead of silently shrinking/altering the gate.
OPERATORS = frozenset("""
    accepted_graph accepted_history as_of changes cluster context counterparts
    current_view diff expand explain filter geometry join metadata nearest
    project query reason recorded_query reference resolve_identity sequence
    similar_candidates support typed_context union window
""".split())
ANALYSES = frozenset("components degree nearest_vectors pagerank shortest_paths".split())
NIGHTLY_TARGET = 10_000


def verify_counts(path):
    """Validate marker output of a successful full-count B2 run.

    This only validates the reported counts. CI must also require both
    cargo test commands to exit successfully on the same candidate commit.
    """
    prefixes = {"NONINTERFERENCE", "NONINTERFERENCE_SCIENCE", "NONINTERFERENCE_WRITES"}
    reports = {}
    for line in path.read_text().splitlines():
        marker, _, body = line.partition(" ")
        require(marker in prefixes and marker not in reports, "invalid or repeated B2 report marker")
        reports[marker] = json.loads(body)
    require(set(reports) == prefixes, "missing B2 report marker")
    engine = reports["NONINTERFERENCE"]
    science = reports["NONINTERFERENCE_SCIENCE"]
    writes = reports["NONINTERFERENCE_WRITES"]["counts"]
    for report, target_key, counts_key, expected in (
            (engine, "cases_per_operator_target", "operators", OPERATORS),
            (science, "cases_per_analysis_target", "analyses", ANALYSES)):
        require(report[target_key] >= NIGHTLY_TARGET, "B2 report is not nightly scale")
        counts = report[counts_key]
        require(set(counts) == expected, "B2 report does not cover the expected operators")
        for name, count in counts.items():
            require(count["cases"] >= NIGHTLY_TARGET and count["ok"] > 0
                    and count["sensitive"] > 0, f"incomplete nightly coverage: {name}")
    require(writes["cases"] >= NIGHTLY_TARGET and writes["ok"] > 0 and writes["errors"] > 0
            and writes["error_codes"].get("E_CONFLICT", 0) > 0
            and writes["declared"] >= reports["NONINTERFERENCE_WRITES"]["worlds"],
            "incomplete generated write coverage")
    return {"profile": "weave-phase-b-nightly-counts/1", "status": "counts-validated",
            "operators": len(OPERATORS), "analyses": len(ANALYSES),
            "minimum_cases_per_operator": min(c["cases"] for c in engine["operators"].values()),
            "minimum_cases_per_analysis": min(c["cases"] for c in science["analyses"].values()),
            "generated_write_cases": writes["cases"],
            "notice": "Counts only; require successful same-commit B2 tests and separate B6 service fixture."}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--service", type=Path, help="built weave-service binary")
    source.add_argument("--noninterference-counts", type=Path, help="fresh B2 full-run marker JSONL")
    parser.add_argument("--report", type=Path)
    args = parser.parse_args()
    report = (main(args.service.resolve(strict=True)) if args.service else
              verify_counts(args.noninterference_counts))
    encoded = json.dumps(report, indent=2)
    if args.report:
        args.report.write_text(encoded + "\n")
    print(json.dumps(report))

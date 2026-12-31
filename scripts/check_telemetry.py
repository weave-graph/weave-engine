#!/usr/bin/env python3
"""C1 experiment (#42): external files -> hardware import -> Weave -> external
range reads -> rule facts -> explain. Synthetic, local, bounded, not a service.
See docs/architecture/ADR-0009-telemetry-boundary.md for the precise scope.
"""
import argparse
import hashlib
import json
import platform
import subprocess
import tempfile
from pathlib import Path
from time import perf_counter

import pyarrow as pa
import pyarrow.compute as pc
import pyarrow.dataset as ds
import pyarrow.ipc as ipc
import pyarrow.parquet as pq

WIDTH = 4096  # one sample per ms
PUBLIC = 7
RULE = {"kind": "rule", "rule_id": "vibration-over-limit", "revision": "1"}
FORMATS = {"parquet": ds.ParquetFileFormat(), "ipc": ds.IpcFileFormat()}


def check(condition, message):
    if not condition:
        raise AssertionError(message)


def readers(sensor):
    return ["owner"] if sensor == "private" else []


def samples(sensor, batch):
    start = batch * WIDTH
    # Above threshold on alternate windows; private fixture always exceeds it.
    high = sensor == "private" or (int(sensor) + batch) % 2 == 0
    return pa.table({
        "sensor": [sensor] * WIDTH,
        "ms": range(start, start + WIDTH),
        "signal": [1000 if high and i == 17 else (i + batch) % 50 for i in range(WIDTH)],
    })


class External:
    """Trusted, throwaway fixture only. Never open a path supplied by a graph."""

    def __init__(self, directory, fmt):
        self.directory = directory
        self.fmt = fmt
        self.catalog = {}
        self.size = 0

    def append(self, sensor, batch):
        table = samples(sensor, batch)
        key = f"{sensor}-{batch}"
        path = self.directory / f"{key}.{self.fmt}"
        with path.open("xb") as file:
            if self.fmt == "parquet":
                pq.write_table(table, file, row_group_size=1024, compression="snappy")
            else:
                with ipc.new_file(file, table.schema) as writer:
                    writer.write_table(table, max_chunksize=1024)
        blob = path.read_bytes()
        self.size += len(blob)
        uri = f"{self.fmt}://synthetic/{key}"
        start = batch * WIDTH
        self.catalog[uri] = (path, sensor, start, start + WIDTH)
        return dict(series_ref_id=key, sensor_id=sensor, series_id=sensor, store_uri=uri,
                    start=start, end=start + WIDTH, readers=readers(sensor),
                    digest="sha256:" + hashlib.sha256(blob).hexdigest())

    def resolve(self, actor, attachment, start, end):
        """One verified immutable file per exact range. Return only [start,end)."""
        if start >= end:
            raise ValueError("empty or inverted query")
        wire = attachment["value"]["value"]
        path, sensor, lo, hi = self.catalog[wire["store_uri"]]
        if readers(sensor) and actor not in readers(sensor):
            raise PermissionError("external store denied access")
        if not (attachment["key"] == "hw:series"
                and attachment["host"] == {"kind": "node", "id": "sensor:" + sensor}
                and attachment["value"]["kind"] == "literal"
                and wire["type"] == "weave.hw.series_ref" and wire["version"] == 1
                and wire["series_id"] == sensor
                and wire["range"] == attachment["valid_time"] == {"start": lo, "end": hi}):
            raise ValueError("reference mismatch")
        with path.open("rb") as file:
            blob = file.read(1_048_577)
        if len(blob) > 1_048_576 or wire["digest"] != "sha256:" + hashlib.sha256(blob).hexdigest():
            raise ValueError("external object too large or changed")
        # Scan the bytes verified above; do not reopen by name after the digest check.
        fragment = FORMATS[self.fmt].make_fragment(pa.py_buffer(blob))
        mask = ((ds.field("sensor") == sensor) & (ds.field("ms") >= max(start, lo))
                & (ds.field("ms") < min(end, hi)))
        data = fragment.to_table(filter=mask, use_threads=False)
        if data["ms"].to_pylist() != list(range(max(start, lo), min(end, hi))):
            raise ValueError("incomplete or unordered fixture series")
        return data


def invoke(args, request=None):
    process = subprocess.run(args, input=json.dumps(request), encoding="utf-8",
                             capture_output=True, timeout=30, check=False)
    response = json.loads(process.stdout)
    if process.returncode or not response["ok"]:
        raise RuntimeError(response.get("error", process.stderr))
    return response["result"]


class Fleet:
    def __init__(self, directory, args):
        self.db = directory / "fleet.db"
        self.hardware = args.hardware
        self.science = args.science

    def load(self, **tables):
        batch = self.db.with_suffix(".json")
        batch.write_text(json.dumps({"tables": tables}), encoding="utf-8")
        return invoke([self.hardware, "import", "--db", self.db, "--actor", "owner",
                       "--graph", "fleet", "--json", batch])

    def execute(self, actor, command):
        args = [self.science, "--db", self.db, "--actor", actor]
        if command["op"] == "write":
            args += ["--write", "fleet"]
        return invoke(args, {"operation": "execute", "program": {
            "version": "1.3.0", "commands": [command]}})["results"][0]

    def read(self, revision, actor="owner", explain=False, **filters):
        query = {"graph_id": "fleet", "revision": revision, **filters}
        command = {"op": "query", "query": query}
        if explain:
            command = {"op": "evaluate", "value": {
                "kind": "explain", "input": {"kind": "query", "query": query}}}
        result = self.execute(actor, command)["result"]
        check(result["coverage"] == "complete", "incomplete graph input")
        return result

    def telemetry(self, revision, actor, start, end):
        return invoke([self.hardware, "telemetry", "--db", self.db, "--actor", actor,
                       "--graph", "fleet", "--unit", "A", "--revision", revision,
                       "--start", str(start), "--end", str(end)])

    def write(self, revision, facts):
        return self.execute("owner", {
            "op": "write", "graph_id": "fleet", "expected_head": revision,
            "changes": [{"change": "assert", "fact": fact} for fact in facts]})


def derive(store, graph, pin):
    """Use only the authorized graph at pin. One stable, full-window mount per sensor."""
    mounts = {e["to"]: e for e in graph["edges"]}
    facts = []
    for attachment in graph["attachments"]:
        mount = mounts[attachment["host"]["id"]]
        interval = attachment["valid_time"]
        check(mount["valid_time"] == {"start": 0, "end": None}, "unexpected mount")
        data = store.resolve("owner", attachment, interval["start"], interval["end"])
        if pc.max(data["signal"]).as_py() <= 900:
            continue
        key = attachment["id"].removeprefix("series:")
        origins = [dict(graph_id="fleet", revision=pin, assertion_id=origin)
                   for origin in (attachment["id"], mount["id"])]
        common = dict(
            valid_time=interval, derived_from=origins, readers=attachment["readers"],
            provenance={"method": RULE, "evidence": [
                {"kind": "assertion", **origin} for origin in origins]})
        node = "incident:" + key
        facts.extend([
            dict(kind="node", id=node, entity_id=node, space_id="hw", type_id="hw.Incident",
                 properties={"title": "Vibration over limit", "severity": "high"}, **common),
            {"kind": "edge", "id": "affected:" + key, "from": node, "to": mount["from"],
             "predicate": "hw:affected", "type_id": "hw:affected", **common},
        ])
    return facts


def verify_events(fleet, head, actor, expected, pins):
    selected = fleet.read(head, actor, predicate="hw:affected", to="unit:A")["graph"]
    events = {e["id"]: e for e in selected["edges"]}
    check(set(events) == expected, "wrong visible events")
    traced = fleet.read(head, actor, explain=True, predicate="hw:affected", to="unit:A")
    provenance = {x["fact"]["assertion_id"]: x["provenance"]
                  for x in traced["fact_provenance"] if x["fact"]["kind"] == "assertion"}
    check(set(provenance) == expected, "wrong explained events")
    for event, edge in events.items():
        key = event.removeprefix("affected:")
        sensor, batch = key.split("-")
        pin = pins[int(batch)]
        start = int(batch) * WIDTH
        check(edge["valid_time"] == {"start": start, "end": start + WIDTH}, "event range")
        origins = [dict(graph_id="fleet", revision=pin, assertion_id=x)
                   for x in ("series:" + key, "measured_by:" + sensor)]
        claim = provenance[event]
        check(edge["derived_from"] == origins and claim["writer"] == "owner"
              and claim["method"] == RULE and claim["evidence"] ==
              [{"kind": "assertion", **r} for r in origins], "explain lost exact evidence")


def expect_error(error, action):
    try:
        action()
    except error:
        return
    raise AssertionError(f"expected {error.__name__}")


def verify_windows(fleet, head, sensors, expected, pins):
    """Check the Rust overlap helper, including both sides of adjacent windows."""
    before = fleet.telemetry(pins[0], "owner", 0, WIDTH * 2)
    check(not before["derived_incidents"] and len(before["series"]) == len(sensors),
          "later events or series appeared before ingestion")
    visible = None
    for actor in ["owner", "analyst"]:
        for start, end in [(WIDTH, WIDTH * 2), (WIDTH - 1, WIDTH + 1)]:
            answer = fleet.telemetry(head, actor, start, end)
            allowed = [s for s in sensors if not readers(s) or actor in readers(s)]
            matching = {f"{s}-{i}" for i in range(2) for s in allowed
                        if i * WIDTH < end and start < (i + 1) * WIDTH}
            check(answer["coverage"] == "complete", "incomplete telemetry read")
            check({r["id"] for r in answer["series"]} == {"series:" + k for k in matching},
                  "wrong telemetry references")
            events = answer["derived_incidents"]
            check(set(events) == expected & {"affected:" + k for k in matching},
                  "wrong telemetry events")
            if actor == "analyst" and start == WIDTH - 1:
                # The two worlds have intrinsically different revision hashes.
                # Compare every returned field except those hashes, checking
                # each hash against its own committed pin first.
                for event, record in events.items():
                    batch = int(event.split("-")[-1])
                    for source in record["derived_from"]:
                        check(source.pop("revision") == pins[batch], "wrong assertion pin")
                visible = answer
    return visible


def verify_ranges(fleet, store, head, private, batches):
    def at(ms):
        graph = fleet.read(head, "analyst", predicate="hw:measured_by",
                           valid_at=ms, **{"from": "unit:A"})["graph"]
        return {r["id"]: r for r in graph.get("attachments", [])}

    for ms in [0, WIDTH - 1, WIDTH, batches * WIDTH]:
        wanted = {f"series:{i}-{ms // WIDTH}" for i in range(PUBLIC)} if ms < batches * WIDTH else set()
        check(set(at(ms)) == wanted, "half-open graph selection or restricted reference leaked")
    attachment = at(0)["series:0-0"]
    check(attachment["value"]["value"]["range"] == {"start": 0, "end": WIDTH},
          "unexpected SeriesRef range")
    wrong = {**attachment, "valid_time": {"start": 0, "end": 1}}
    expect_error(ValueError, lambda: store.resolve("analyst", wrong, 0, 1))
    for start, end in [(-1, 1), (16, 18), (WIDTH - 1, WIDTH + 1), (WIDTH, WIDTH + 1)]:
        data = store.resolve("analyst", attachment, start, end)
        check(data["ms"].to_pylist() == [i for i in range(WIDTH) if start <= i < end],
              "range mismatch")
    expect_error(ValueError, lambda: store.resolve("owner", attachment, 1, 1))
    if private:
        refs = fleet.read(head, valid_at=0, predicate="hw:measured_by")["graph"]["attachments"]
        hidden = next(r for r in refs if r["id"] == "series:private-0")
        expect_error(PermissionError, lambda: store.resolve("analyst", hidden, 0, 1))
    path = store.catalog[attachment["value"]["value"]["store_uri"]][0]
    with path.open("ab") as file:
        file.write(b"changed")
    expect_error(ValueError, lambda: store.resolve("analyst", attachment, 0, 1))
    path.rename(path.with_suffix(".missing"))
    expect_error(FileNotFoundError, lambda: store.resolve("analyst", attachment, 0, 1))


def run(args, directory, fmt, private, batches):
    fleet = Fleet(directory, args)
    store = External(directory, fmt)
    sensors = [str(i) for i in range(PUBLIC)] + (["private"] if private else [])
    fleet.load(models=[dict(model_id="M", name="M")],
               units=[dict(serial="A", model_id="M", commissioned_at=0)],
               sensors=[dict(sensor_id=s, kind="vibration", readers=readers(s)) for s in sensors],
               sensor_mounts=[dict(sensor_id=s, serial="A", mount_id=s, valid_from=0,
                                   readers=readers(s)) for s in sensors])
    expected, pins = set(), []
    elapsed = {"external_append": 0, "graph_import": 0, "graph_read": 0,
               "resolve_and_derive": 0, "event_write": 0}
    begin = perf_counter()
    for batch in range(batches):
        start = perf_counter()
        rows = [store.append(s, batch) for s in sensors]
        appended = perf_counter()
        receipt = fleet.load(series=rows)
        imported = perf_counter()
        check(receipt["asserted"] == len(sensors), "not an append")
        pin = receipt["head"]
        pins.append(pin)
        graph = fleet.read(pin, predicate="hw:measured_by", valid_at=batch * WIDTH,
                           **{"from": "unit:A"})["graph"]
        queried = perf_counter()
        check(len(graph["attachments"]) == len(sensors), "wrong input count")
        facts = derive(store, graph, pin)
        resolved = perf_counter()
        written = fleet.write(pin, facts)
        finished = perf_counter()
        check(written["kind"] == "committed", "derived facts not appended")
        head = written["revision"]
        elapsed["external_append"] += appended - start
        elapsed["graph_import"] += imported - appended
        elapsed["graph_read"] += queried - imported
        elapsed["resolve_and_derive"] += resolved - queried
        elapsed["event_write"] += finished - resolved
        expected.update(f"affected:{s}-{batch}" for s in sensors
                        if s == "private" or (int(s) + batch) % 2 == 0)

    seconds = perf_counter() - begin
    retry = fleet.load(series=rows)
    check(retry["head"] == head and not retry["revisions"] and retry["unchanged"] == len(rows),
          "series replay wrote facts")
    check(fleet.write(head, facts) == {"kind": "unchanged", "revision": head},
          "derived batch replay wrote facts")
    verify_events(fleet, head, "owner", expected, pins)
    visible = {event for event in expected if "private" not in event}
    verify_events(fleet, head, "analyst", visible, pins)
    graph = fleet.read(head)["graph"]
    refs = len(sensors) * batches
    for row in graph["attachments"]:
        wire = row["value"]["value"]
        check(row["key"] == "hw:series"
              and set(wire) == {"type", "version", "series_id", "store_uri", "range", "digest"}
              and wire["store_uri"] in store.catalog, "non-reference content in attachment")
    check(len(graph["nodes"]) == 2 + len(sensors) + len(expected)
          and len(graph["edges"]) == 1 + len(sensors) + len(expected)
          and len(graph["attachments"]) == refs and not graph.get("assertions")
          and '"signal"' not in json.dumps(graph), "graph shape exceeds metadata and rule facts")
    public_view = verify_windows(fleet, head, sensors, expected, pins)
    verify_ranges(fleet, store, head, private, batches)
    count = refs + 2 * len(expected)
    return public_view, dict(
        format=fmt, batches=batches, sensors=len(sensors), samples=refs * WIDTH,
        external_bytes=store.size, graph_facts=count, series_refs=refs,
        events=len(expected), seconds=round(seconds, 6),
        stages_s={k: round(v, 6) for k, v in elapsed.items()},
        samples_per_s=round(refs * WIDTH / seconds, 1),
        facts_per_s=round(count / seconds, 1))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--hardware", type=Path, required=True)
    parser.add_argument("--science", type=Path, required=True)
    parser.add_argument("--batches", type=int, default=4)
    args = parser.parse_args()
    if not 2 <= args.batches <= 32:
        parser.error("--batches must be 2..32")
    reports = []
    for fmt in FORMATS:
        with tempfile.TemporaryDirectory() as temp:
            control, _ = run(args, Path(temp), fmt, False, args.batches)
        with tempfile.TemporaryDirectory() as temp:
            view, report = run(args, Path(temp), fmt, True, args.batches)
            check(view == control, "restricted data changed the visible telemetry answer")
            reports.append(report)
    print(json.dumps(dict(system=platform.system(), machine=platform.machine(),
                          python=platform.python_version(), pyarrow=pa.__version__,
                          results=reports), indent=2))


if __name__ == "__main__":
    main()

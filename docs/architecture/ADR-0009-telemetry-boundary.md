# ADR 0009: telemetry storage boundary

Status: **proposed**, not accepted. Bounded experiment for
[C1 / #42](https://github.com/weave-graph/weave-engine/issues/42).
This does not set the Phase C target or authorize a production backend.

## Problem

A graph of 50,000 sensors should not have to revise one node per reading.
The graph must be able to say *which* observations support a claim, which
unit the sensor was mounted on, when the claim applied, and who can see it.
A different file at yesterday's URI must not silently change the evidence.

## Proposal

1. Keep raw samples in an external, versioned store. Prefer immutable
   Parquet objects for a first integration; keep the interface independent
   of format. The existing [SeriesRef](../HARDWARE_MODEL.md#seriesref)
   identifies one series, one half-open range and its digest. No change to
   the hardware schema, core contract or Weave store.
2. Write and verify external bytes first. Publish references in batches
   using stable identities. For the experiment each object holds **one**
   exact range of **one** series. Its digest is SHA-256 of those file bytes,
   not of a clipped query, logical rows or all files in a directory.
   Re-encoding changes the digest. A new encoding needs a new immutable
   object; keep the old one until the retention policy permits removal.
3. Resolve only authorized, typed references through a host-owned catalog.
   A URI is a lookup key, never permission to access a path or a network.
   Check the external read grant independently. Verify the digest and scan
   those same bytes by series ID and time. A missing, changed, unreadable
   or incomplete object is an error, **not** a complete empty window.
   Real deployments must also enforce tenant, mounting and time scopes at
   the external boundary. Permission to see a reference alone conveys
   no sample access.
4. Derive incident nodes and affected edges from an engine-selected revision.
   Both records carry the series attachment and mount as exact assertion
   origins in `derived_from` and as provenance evidence, plus a revisioned
   rule method and the source readers. Only the engine assigns writer and
   recorded time. Assert a batch under an expected head. A replay uses the
   original evidence pins and stable fact IDs; a genuine correction needs
   a new version, not a replay with silently changed inputs.
5. The graph reader uses a single revision across the reference and incident
   reads. Series hits retain the original digest and range. Check simultaneous
   overlap before using a hit: an incident can close before its affected
   edge, and a sensor can move before its sample file ends. The link CLI does
   not authorize fetching a complete file across different unit assignments.

## Alternatives and evidence

[Local paired experiment](../measurements/2026-12-31-c1-external.md):
Snappy Parquet versus uncompressed Arrow IPC, both real external file
layouts tested through the same Weave CLI path. IPC is a useful control
for an append-oriented local pipeline; this is **not** a comparison with
a TSDB or a native series engine. Parquet is a candidate for its smaller
files on this fixture, not a throughput winner by assumption. Neither
format supplies authorization, durability policy or an atomic transaction
across stores. Do not select native storage without evidence the external
path misses an agreed target.

## Open before acceptance

- Measure repeated optimized runs with representative signal distributions,
  object sizes, storage latency, backlog, query mix and retention active.
  Include cold and warm reads, tail latencies, sustained rates and recovery.
  Define the target from those measurements, not the small local run.
- Resolve orphaned files, retries after partial failure, late data and
  corrected windows. The example uses two graph commits and no external
  transaction, durable catalog, outage recovery or correction scheduler.
- Validate scalable partitioning, erasure and unavailable historical data;
  the fixture's file-per-window design and full-file digest check are
  deliberately bounded. Larger objects may require authenticated subranges.
- Validate multi-unit subgraphs, changing mounts and external grants,
  filtered partial coverage and tenant revocation end to end. The experiment
  has one unit, static mounts, public or owner-only visibility, and a single
  threshold rule. A graph incident is a declared derivation, not proof the
  writer faithfully ran that rule.

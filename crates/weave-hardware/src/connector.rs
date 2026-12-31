//! Bounded local C2 ingestion over the A5 event model. The adapter only
//! decodes input; the runner owns placement, ordering, and acknowledgment.
use crate::mapping::batch_facts;
use crate::schema::{self, SCHEMA_REVISION};
use crate::{error, Result, Target, Update};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use weave_contract::provenance::FactRef;
use weave_contract::{
    Command, CommandResult, Coverage, Fact, FactChange, MetadataHost, MetadataValue, Program,
    QueryPlan, VERSION,
};
use weave_engine::{Engine, HostContext};

pub const MAX_RECORD_BYTES: usize = 1024 * 1024;
pub const MAX_STREAM_EVENTS: u64 = 256;
const MAX_EVENT_FACTS: usize = 4096;
const RECEIPT_KEY: &str = "hw:connector-receipt-v1";
const CHECKPOINT_KEY: &str = "hw:connector-checkpoint-v1";

/// A host-installed local decoder; never obtained from a payload. Assign a
/// new format ID whenever decoding semantics change.
pub trait IngestionAdapter {
    fn format_id(&self) -> &str;
    fn decode(&self, record: &[u8]) -> Result<Update>;
}

/// One existing A5 updates.jsonl record. Reading files, framing streams and
/// acknowledging the external source are responsibilities of the trusted host.
#[derive(Debug, Default, Clone, Copy)]
pub struct UpdateJsonl;
impl IngestionAdapter for UpdateJsonl {
    fn format_id(&self) -> &str {
        "a5-update-jsonl-v1"
    }

    fn decode(&self, record: &[u8]) -> Result<Update> {
        if record.len() > MAX_RECORD_BYTES {
            return Err(budget());
        }
        let line = std::str::from_utf8(record)
            .map_err(|_| error("E_HW_INPUT", "connector expects UTF-8"))?;
        Update::parse(line)
    }
}

/// Host-owned stream binding, never parsed from the source record. A source
/// identifies a single ordered export/journal, not its individual row claims.
#[derive(Debug, Clone, Copy)]
pub struct SourceBinding<'a> {
    pub stream: &'a str,
    pub source: &'a str,
}

/// The result contains no global cursor or receipt data. A duplicate means
/// that the exact canonical source record was already committed.
#[derive(Debug, PartialEq, Eq)]
pub enum IngestOutcome {
    Committed { seq: u64 },
    Duplicate { seq: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    stream: String,
    source: String,
    writer: String,
    format: String,
    mapping: String,
    seq: u64,
    digest: String,
    previous: Option<String>,
}

fn budget() -> crate::Error {
    error("E_BUDGET", "connector record or stream exceeds its bound")
}

fn unavailable() -> crate::Error {
    error(
        "E_CONNECTOR_STATE",
        "connector state is unavailable or inconsistent",
    )
}

fn conflict() -> crate::Error {
    error(
        "E_CONNECTOR_CONFLICT",
        "sequence already belongs to a different source record",
    )
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn commitment(receipt: &Receipt) -> Result<String> {
    Ok(digest(
        &serde_json::to_vec(receipt).map_err(|_| unavailable())?,
    ))
}

fn prefix(stream: &str) -> String {
    format!("hw:connector:v1:{}:", digest(stream.as_bytes()))
}

fn receipt_id(prefix: &str, seq: u64) -> String {
    format!("{prefix}receipt:{seq}")
}

fn checkpoint_id(prefix: &str) -> String {
    format!("{prefix}checkpoint")
}

fn metadata(id: &str, key: &str, receipt: &Receipt, host: &HostContext) -> Result<Fact> {
    serde_json::from_value(json!({
        "kind":"attachment", "id":id, "host":{"kind":"graph"}, "key":key,
        "value":{"kind":"literal","value":receipt},
        "valid_time":{"start":0}, "readers":[host.principal]
    }))
    .map_err(|_| unavailable())
}

fn receipt_from_value(
    value: &Value,
    binding: SourceBinding<'_>,
    format: &str,
    host: &HostContext,
) -> Result<Receipt> {
    let receipt: Receipt = serde_json::from_value(value.clone()).map_err(|_| unavailable())?;
    if receipt.stream != binding.stream
        || receipt.source != binding.source
        || receipt.writer != host.principal
        || receipt.format != format
        || receipt.mapping != SCHEMA_REVISION
        || !(1..=MAX_STREAM_EVENTS).contains(&receipt.seq)
        || receipt.digest.len() != 64
        || !receipt
            .digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(unavailable());
    }
    Ok(receipt)
}

/// Validate the entire bounded journal and the exact raw metadata at the
/// observed head.
fn journal(
    engine: &mut Engine,
    host: &HostContext,
    target: &Target,
    binding: SourceBinding<'_>,
    format: &str,
    head: &str,
) -> Result<Vec<Receipt>> {
    let prefix = prefix(binding.stream);
    // Header query reads graph-hosted metadata through engine authorization,
    // not the raw SQLite rows. Receipts of other streams remain private.
    let mut results = engine.execute(
        &Program {
            source_revisions: vec![],
            version: VERSION.into(),
            commands: vec![Command::Query {
                query: QueryPlan {
                    graph_id: target.graph.clone(),
                    branch_id: target.branch.clone(),
                    revision: Some(head.into()),
                    predicate: Some("hw:header-only".into()),
                    from: None,
                    to: None,
                    valid_at: None,
                    include_metadata: false,
                    max_depth: 8,
                },
            }],
        },
        host,
    )?;
    let Some(CommandResult::Queried { result }) = results.pop() else {
        return Err(unavailable());
    };
    if result.graph.schema.as_ref() != Some(&schema::graph_schema()) {
        return Err(error(
            "E_HW_SCHEMA",
            "initialize the hardware reference graph first",
        ));
    }
    if result.coverage != Coverage::Complete {
        return Err(unavailable());
    }
    let mut recorded = BTreeMap::new();
    for entry in result.fact_provenance {
        if let FactRef::Assertion {
            graph_id,
            revision,
            assertion_id,
        } = entry.fact
        {
            if assertion_id.starts_with(&prefix)
                && (graph_id != target.graph
                    || revision != head
                    || entry.provenance.writer != host.principal
                    || entry.provenance.review.is_some()
                    || recorded
                        .insert(assertion_id, entry.provenance.recorded_at_ms)
                        .is_some())
            {
                return Err(unavailable());
            }
        }
    }
    let mut receipts = Vec::new();
    let mut expected = Vec::new();
    let mut checkpoint = None;
    for attachment in result.graph.attachments {
        if !attachment.id.starts_with(&prefix) {
            continue;
        }
        if !recorded.contains_key(&attachment.id)
            || attachment.host != MetadataHost::Graph
            || attachment.readers != [host.principal.clone()]
            || !attachment.reader_groups.is_empty()
        {
            return Err(unavailable());
        }
        let MetadataValue::Literal { value } = attachment.value else {
            return Err(unavailable());
        };
        let receipt = receipt_from_value(&value, binding, format, host)?;
        let key = if attachment.id == checkpoint_id(&prefix) && checkpoint.is_none() {
            checkpoint = Some(receipt.clone());
            CHECKPOINT_KEY
        } else if attachment.id == receipt_id(&prefix, receipt.seq) {
            receipts.push(receipt.clone());
            RECEIPT_KEY
        } else {
            return Err(unavailable());
        };
        if attachment.key != key || expected.len() > MAX_STREAM_EVENTS as usize {
            return Err(unavailable());
        }
        expected.push(metadata(&attachment.id, key, &receipt, host)?);
    }
    receipts.sort_by_key(|r| r.seq);
    if recorded.len() != expected.len()
        || receipts
            .iter()
            .enumerate()
            .any(|(i, r)| r.seq != i as u64 + 1)
        || checkpoint.as_ref() != receipts.last()
    {
        return Err(unavailable());
    }
    // Link every receipt to its predecessor and bind the checkpoint to
    // the most recent receipt's engine-recorded writer and time. The chain
    // detects inconsistent edits; it is not protection against a privileged
    // writer replacing all control metadata together.
    let mut previous = None;
    for receipt in &receipts {
        if receipt.previous != previous {
            return Err(unavailable());
        }
        previous = Some(commitment(receipt)?);
    }
    if let Some(last) = receipts.last() {
        if recorded.get(&checkpoint_id(&prefix)) != recorded.get(&receipt_id(&prefix, last.seq)) {
            return Err(unavailable());
        }
    }
    // Query materializes authorized data. Reconcile the expected raw facts as
    // well, to detect altered flags, provenance, ACLs, etc. and to check Write
    // authority even on duplicate delivery. Guard all preflights by head.
    let plan = engine.reconcile_facts(&target.graph, &target.branch, &expected, host)?;
    if plan.head.as_deref() != Some(head) || !plan.changes.is_empty() {
        return Err(unavailable());
    }
    Ok(receipts)
}

/// Apply one trusted local source record. Pin a stream name to a source and
/// writer for a dedicated initialized target; source sequence begins at one.
/// Replay never reapplies old corrections. The source must acknowledge only
/// after success. No transport, I/O, implicit schema creation or retries.
pub fn ingest(
    engine: &mut Engine,
    host: &HostContext,
    target: &Target,
    binding: SourceBinding<'_>,
    adapter: &impl IngestionAdapter,
    record: &[u8],
) -> Result<IngestOutcome> {
    let format = adapter.format_id();
    if !valid_name(binding.stream) || !valid_name(binding.source) || !valid_name(format) {
        return Err(error(
            "E_HW_INPUT",
            "invalid connector stream, source or format ID",
        ));
    }
    if record.len() > MAX_RECORD_BYTES {
        return Err(budget());
    }
    // Normalize adapter output through the existing validated A5 parser.
    let canonical = adapter.decode(record)?.to_line();
    if canonical.len() > MAX_RECORD_BYTES {
        return Err(budget());
    }
    let update = Update::parse(&canonical)?;
    if !(1..=MAX_STREAM_EVENTS).contains(&update.seq) {
        return Err(budget());
    }
    let head = engine.head(&target.graph, &target.branch)?.ok_or_else(|| {
        error(
            "E_HW_SCHEMA",
            "initialize the hardware reference graph first",
        )
    })?;
    let receipts = journal(engine, host, target, binding, format, &head)?;
    let receipt = Receipt {
        stream: binding.stream.into(),
        source: binding.source.into(),
        writer: host.principal.clone(),
        format: format.into(),
        mapping: SCHEMA_REVISION.into(),
        seq: update.seq,
        digest: digest(update.to_line().as_bytes()),
        previous: if update.seq > 1 {
            receipts
                .get(update.seq as usize - 2)
                .map(commitment)
                .transpose()?
        } else {
            None
        },
    };
    if let Some(previous) = receipts.get(update.seq as usize - 1) {
        return if previous == &receipt {
            Ok(IngestOutcome::Duplicate { seq: update.seq })
        } else {
            Err(conflict())
        };
    }
    if update.seq != receipts.len() as u64 + 1 {
        return Err(error(
            "E_CONNECTOR_ORDER",
            "connector source sequence is not contiguous",
        ));
    }
    let mut facts = batch_facts(&update.batch)?;
    if facts.is_empty() || facts.len() > MAX_EVENT_FACTS {
        return Err(budget());
    }
    let prefix = prefix(binding.stream);
    facts.push(metadata(
        &receipt_id(&prefix, update.seq),
        RECEIPT_KEY,
        &receipt,
        host,
    )?);
    facts.push(metadata(
        &checkpoint_id(&prefix),
        CHECKPOINT_KEY,
        &receipt,
        host,
    )?);
    let plan = engine.reconcile_facts(&target.graph, &target.branch, &facts, host)?;
    if plan.head.as_deref() != Some(head.as_str()) {
        return Err(unavailable());
    }
    // A hidden live receipt looks absent to reconciliation, but the engine
    // atomically refuses a conflicting assert. Never correct a receipt ID.
    let receipt_is_assert = plan.changes.iter().any(|change| {
        matches!(change,
        FactChange::Assert { fact } if fact.id() == receipt_id(&prefix, update.seq))
    });
    let checkpoint_change = plan.changes.iter().any(|change| match change {
        FactChange::Assert { fact } => update.seq == 1 && fact.id() == checkpoint_id(&prefix),
        FactChange::Correct { fact, .. } => update.seq > 1 && fact.id() == checkpoint_id(&prefix),
        _ => false,
    });
    if !receipt_is_assert || !checkpoint_change {
        return Err(unavailable());
    }
    let out = engine.execute(
        &Program {
            source_revisions: vec![],
            version: VERSION.into(),
            commands: vec![Command::Write {
                graph_id: target.graph.clone(),
                branch_id: target.branch.clone(),
                expected_head: Some(Some(head)),
                changes: plan.changes,
            }],
        },
        host,
    )?;
    if !matches!(out.first(), Some(CommandResult::Committed { .. })) {
        return Err(unavailable());
    }
    Ok(IngestOutcome::Committed { seq: update.seq })
}

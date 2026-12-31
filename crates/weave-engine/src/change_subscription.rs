//! Experimental C2 push to a synchronous trusted-host sink. Never expose the
//! raw outbox envelope: even a revision digest depends on hidden records.
use super::*;
use weave_contract::traversal::{ChangeEntry, MAX_LIMIT};

fn manifest(id: &str, scope: SubscriptionScope, host: &HostContext) -> AdapterManifest {
    AdapterManifest {
        id: id.into(),
        version: "1".into(),
        artifact_digest: CHANGE_ARTIFACT.into(),
        config_revision: "1".into(),
        principal: host.principal.clone(),
        subscriptions: vec![scope],
        output_graphs: vec![],
        effect_destinations: vec![],
        max_attempts: 20,
        lease_ms: 30_000,
        max_pending_events: 100_000,
        projection_replay: false,
    }
}

impl Engine {
    /// Pin one reader and branch to a fresh durable adapter ID. The host
    /// starts it with `set_adapter_state_for(id, "running", host)`. Reinstall
    /// does not reset a checkpoint, pending work or a paused lifecycle.
    pub fn install_change_subscription(
        &self,
        id: &str,
        scope: SubscriptionScope,
        host: &HostContext,
    ) -> Result<()> {
        if !valid_id(id)
            || !valid_id(&host.principal)
            || !valid_id(&scope.graph_id)
            || !valid_id(&scope.branch_id)
        {
            return Err(err("E_ID", "identifiers require 1 to 512 UTF-8 bytes"));
        }
        let tx = rusqlite::Transaction::new_unchecked(
            &self.conn,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        let _clock = self.operation_write_scope()?;
        self.require_graph(host, &scope.graph_id, Permission::Read)?;
        self.install_adapter(&manifest(id, scope, host), host)?;
        tx.commit()?;
        Ok(())
    }

    pub(super) fn require_change_subscription(
        &self,
        installed: &AdapterManifest,
        host: &HostContext,
    ) -> Result<()> {
        let unavailable = || err("E_ADAPTER_BOUND", "not a change subscription");
        let scope = installed.subscriptions.first().ok_or_else(unavailable)?;
        if *installed != manifest(&installed.id, scope.clone(), host)
            || self.is_recorded_actor(&installed.id)?
            || self.is_compiled_handler(&installed.id)?
            || self.projection_state(&installed.id)?.is_some()
        {
            return Err(unavailable());
        }
        self.require_graph(host, &scope.graph_id, Permission::Read)
    }

    /// Drive at most one committed occurrence. On a nonempty authorized A3
    /// difference the host's short, non-reentrant callback runs under a write
    /// transaction. Return Ok only after accepting the batch durably; errors
    /// and process death leave it eligible for retry after lease expiry.
    /// No callback for empty differences, idle scans or outstanding leases.
    /// The host must keep driving the pump; after 20 attempts,
    /// `E_DEAD_LETTER` requires explicit `replay_handler_dead_letter`.
    pub fn push_changes_for(
        &mut self,
        id: &str,
        host: &HostContext,
        accept: impl FnOnce(&[ChangeEntry]) -> Result<()>,
    ) -> Result<()> {
        let Some(event) = self.poll_adapter_boundary(id, PollMode::Changes, Some(host), || {})?
        else {
            return Ok(());
        };
        // Leasing and delivery are separate transactions. Resolve permissions
        // again *here* so a revocation between them cannot release stale data.
        let _budget = self.read_budget.enter();
        let tx = rusqlite::Transaction::new_unchecked(
            &self.conn,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        let _clock = self.operation_write_scope()?;
        self.require_adapter_host(id, host)?;
        let (installed, state, checkpoint) = self.dispatch_manifest(id)?;
        self.require_change_subscription(&installed, host)?;
        if state != "running" && state != "draining" {
            return Err(err("E_PAUSED", "adapter is not running"));
        }
        self.reject_governed_effect_adapter(id)?;
        self.require_replay_checkpoint(id)?;
        self.require_uncanceled_delivery(id, &event.id)?;
        self.check_lease(id, &event.id, &event.lease)?;
        self.require_causal_work(id, &event.id)?;
        let (graph, branch, revision, sequence) = self
            .matching_occurrence(&installed, &event.id)?
            .ok_or_else(|| err("E_UNAVAILABLE", "delivery is unavailable"))?;
        // Imported/accepted snapshots can move a branch without a local
        // parent edge. Do not invent a delta or skip them.
        if sequence <= checkpoint || !event.id.starts_with("commit:") {
            return Err(err("E_UNAVAILABLE", "expected a local commit"));
        }
        let parent: Option<String> = self.conn.query_row(
            "SELECT parent FROM revisions WHERE graph_id=?1 AND branch_id=?2 AND revision=?3",
            params![graph, branch, revision],
            |r| r.get(0),
        )?;
        let result = self.changes_between(
            &graph,
            parent,
            Some(revision),
            (&[], &[]),
            MAX_LIMIT as usize,
            host,
        )?;
        if result.coverage != Coverage::Complete {
            return Err(err("E_UNAVAILABLE", "incomplete change coverage"));
        }
        let changes = result
            .changes
            .ok_or_else(|| err("E_UNAVAILABLE", "missing change set"))?;
        if !changes.entries.is_empty() {
            accept(&changes.entries)?;
        }
        self.advance_projection_scan_checkpoint(id, sequence)?;
        self.conn
            .execute("DELETE FROM dispatch_pending WHERE adapter=?1", [id])?;
        tx.commit()?;
        Ok(())
    }
}

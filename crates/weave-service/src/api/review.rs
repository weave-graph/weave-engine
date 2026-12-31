//! Optional review (B5) over HTTP and MCP. Only the authenticated host
//! supplies authority. In particular there is no privileged list, proposal
//! lookup, or retry as the reviewer when an accepted write fails.
use super::{admit_ids, call, json_body, published, Caller, Ctx, Done, Failed, Service};
use crate::error::ApiError;
use crate::tenant::TenantState;
use axum::body::Bytes;
use axum::extract::{rejection::BytesRejection, State};
use axum::response::Response;
use axum::Extension;
use serde_json::{json, Value};
use weave_contract::{facts::Fact, provenance::Method, FactChange};
use weave_engine::{ReviewContent, ReviewRequest, ReviewVerdict};

fn operation(request: &ReviewRequest) -> &'static str {
    match request {
        ReviewRequest::Policy { .. } => "review.policy",
        ReviewRequest::SetPolicy { .. } => "review.set_policy",
        ReviewRequest::Propose { .. } => "review.propose",
        ReviewRequest::Amend { .. } => "review.amend",
        ReviewRequest::Withdraw { .. } => "review.withdraw",
        ReviewRequest::Vote(vote) => match vote.verdict {
            ReviewVerdict::Approve => "review.accept",
            ReviewVerdict::Reject => "review.reject",
        },
        ReviewRequest::Show { .. } => "review.show",
        ReviewRequest::List(_) => "review.list",
    }
}

pub(super) async fn post(
    State(service): State<Service>,
    Extension(caller): Extension<Caller>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let request = json_body::<ReviewRequest>(body);
    let name = request.as_ref().map_or("review.invalid", operation);
    call(
        &service,
        caller,
        name,
        true,
        Box::new(move |state, ctx| {
            let request = request?;
            let mut done = Done::default();
            done.body = run(state, ctx, &request, &mut done).map_err(|error| Failed {
                error,
                graphs: named(&request),
            })?;
            Ok(done)
        }),
    )
    .await
}

/// On failure only record graph names supplied by the caller, never one
/// discovered by resolving a proposal ID.
fn named(request: &ReviewRequest) -> Vec<String> {
    match request {
        ReviewRequest::Policy { graph_id }
        | ReviewRequest::SetPolicy { graph_id, .. }
        | ReviewRequest::Propose { graph_id, .. } => vec![graph_id.clone()],
        ReviewRequest::List(filter) => vec![filter.graph_id.clone()],
        _ => vec![],
    }
}

fn human_claim(change: &FactChange) -> bool {
    let fact = match change {
        FactChange::Assert { fact } | FactChange::Correct { fact, .. } => fact,
        FactChange::Retract { .. } => return false,
    };
    let claim = match fact {
        Fact::Node(n) => &n.provenance,
        Fact::Edge(e) => &e.provenance,
        Fact::StructuralEdge(e) => &e.provenance,
        Fact::Assertion(a) => &a.provenance,
        Fact::Attachment(a) => &a.provenance,
        Fact::Embedding(e) => &e.provenance,
        Fact::EmbeddingSpace(_) => return false,
    };
    claim.as_ref().is_some_and(|p| p.method == Method::Human)
}

/// Charge the proposer once per successful submitted version, not the
/// reviewer who happens to supply the last vote. No quota check inspects
/// a proposal before establishing its visibility.
pub(super) fn run(
    state: &mut TenantState,
    ctx: &Ctx,
    request: &ReviewRequest,
    done: &mut Done,
) -> Result<Value, ApiError> {
    let host = &ctx.host;
    let engine = &state.engine;
    done.graphs = named(request);
    match request {
        ReviewRequest::Propose { changes, .. } | ReviewRequest::Amend { changes, .. } => {
            admit_ids(changes, ctx)?;
            if ctx.agent && changes.iter().any(human_claim) {
                return Err(ApiError::new(
                    weave_mcp::codes::CLAIM,
                    "an agent cannot claim a human method",
                ));
            }
            let count = changes.len() as u64;
            state
                .quotas
                .check_writes(&ctx.principal, &ctx.quota, count, ctx.now_ms)?;
            let receipt = engine.review_request(request, host)?;
            state
                .quotas
                .record_writes(&ctx.principal, count, ctx.now_ms);
            Ok(receipt)
        }
        ReviewRequest::Vote(vote) => {
            let proposal = engine.vote_review(vote, host)?;
            // A successful vote can be non-final, reject, or install a
            // policy. Only a published fact revision is a graph write.
            if let (ReviewContent::Facts { changes, .. }, Some(revision)) = (
                &proposal.content,
                proposal
                    .decision
                    .as_ref()
                    .and_then(|d| d.revision.as_deref()),
            ) {
                published(&proposal.graph_id, revision, changes, done);
            } else {
                done.graphs.push(proposal.graph_id.clone());
            }
            Ok(json!(proposal))
        }
        ReviewRequest::Show { proposal_id } => {
            let proposal = engine.review_proposal(proposal_id, host)?;
            done.graphs.push(proposal.graph_id.clone());
            Ok(json!(proposal))
        }
        ReviewRequest::Withdraw { proposal_id } => {
            let proposal = engine.withdraw_review(proposal_id, host)?;
            done.graphs.push(proposal.graph_id.clone());
            Ok(json!(proposal))
        }
        ReviewRequest::Policy { .. } | ReviewRequest::SetPolicy { .. } | ReviewRequest::List(_) => {
            Ok(engine.review_request(request, host)?)
        }
    }
}

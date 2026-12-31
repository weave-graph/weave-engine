//! Optional review (B5). Parse only the four advertised operations. In
//! particular a vote takes its verdict from the tool, never its arguments.
//! The service supplies IDs and calls the engine as the credential holder.
use crate::agent::{assert_schema, plan_assert, plan_retract, retract_schema};
use crate::{check_arguments, codes, failure, parse, with_kind, Tool};
use serde::Deserialize;
use serde_json::{json, Value};
use weave_contract::Command;
use weave_engine::{
    Error, ReviewProposalFilter, ReviewRequest, ReviewStatus, ReviewVerdict, ReviewVote,
    MAX_REVIEW_LIST,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    graph_id: String,
    after: Option<String>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Vote {
    proposal_id: String,
    digest: String,
    note: Option<String>,
}

/// The engine operation and, for proposals only, the client's ref/ID map.
pub struct ReviewPlan {
    pub request: ReviewRequest,
    pub facts: Option<Vec<Value>>,
}

/// Build a review request without granting authority or reading the store.
pub fn plan(
    tool: Tool,
    mut arguments: Value,
    mint: impl FnMut() -> String,
) -> Result<ReviewPlan, Error> {
    check_arguments(&arguments)?;
    let mut facts = None;
    let request = match tool {
        Tool::Propose => {
            // Require an explicit discriminant: missing provenance must
            // never turn a malformed assertion into a retraction.
            let kind = arguments
                .as_object_mut()
                .and_then(|object| object.remove("kind"))
                .unwrap_or_default();
            let planned = match kind.as_str() {
                Some("assert") => plan_assert(arguments, mint)?,
                Some("retract") => plan_retract(arguments)?,
                _ => {
                    return Err(failure(
                        codes::INPUT,
                        "propose needs kind assert or retract",
                    ))
                }
            };
            let Command::Write {
                graph_id,
                branch_id,
                changes,
                expected_head: None,
            } = planned.command
            else {
                return Err(failure(
                    codes::INPUT,
                    "expected one unconditional fact write",
                ));
            };
            facts = Some(planned.facts);
            ReviewRequest::Propose {
                graph_id,
                branch_id,
                changes,
            }
        }
        Tool::Pending => {
            let Pending {
                graph_id,
                after,
                limit,
            } = parse(tool, arguments)?;
            ReviewRequest::List(ReviewProposalFilter {
                graph_id,
                after,
                limit,
                status: Some(ReviewStatus::Pending),
            })
        }
        Tool::Accept | Tool::Reject => {
            let Vote {
                proposal_id,
                digest,
                note,
            } = parse(tool, arguments)?;
            ReviewRequest::Vote(ReviewVote {
                proposal_id,
                digest,
                note,
                verdict: if tool == Tool::Accept {
                    ReviewVerdict::Approve
                } else {
                    ReviewVerdict::Reject
                },
            })
        }
        _ => return Err(failure(codes::INPUT, "expected a review tool")),
    };
    Ok(ReviewPlan { request, facts })
}

pub(crate) fn propose_schema() -> Value {
    json!({"type":"object","oneOf":[with_kind(assert_schema(), "assert"), with_kind(retract_schema(), "retract")]})
}

pub(crate) fn pending_schema() -> Value {
    json!({"type":"object", "properties":{
        "graph_id":{"type":"string"},
        "after":{"type":"string","description":"The last visible proposal id of the previous page"},
        "limit":{"type":"integer","minimum":1,"maximum":MAX_REVIEW_LIST,"default":50}},
        "required":["graph_id"],"additionalProperties":false})
}

pub(crate) fn vote_schema() -> Value {
    json!({"type":"object", "properties":{
        "proposal_id":{"type":"string"},
        "digest":{"type":"string","description":"Exact digest returned by pending"},
        "note":{"type":"string","minLength":1,"maxLength":2048,"description":"At most 2048 UTF-8 bytes"}},
        "required":["proposal_id","digest"],"additionalProperties":false})
}

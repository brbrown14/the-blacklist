//! The admin `OpenAPI` document (`GET /admin/api/v1/openapi.json`, staff
//! only). Built by hand from the route table below; request and response
//! bodies are described in `admin-api.md` and typed loosely here.

use axum::{Extension, Json};
use serde_json::{json, Map, Value};

use crate::auth::{Actor, Permission};
use crate::error::ApiResult;

/// One operation: method, path, permission, whether `If-Match` is needed,
/// summary.
pub type Op = (&'static str, &'static str, &'static str, bool, &'static str);

/// Every operation the admin router serves.
pub const OPERATIONS: &[Op] = &[
    (
        "get",
        "/auth/login",
        "none",
        false,
        "Start the OIDC login; 302 to the provider",
    ),
    (
        "get",
        "/auth/callback",
        "none",
        false,
        "Finish the OIDC login; 302 to return_to",
    ),
    (
        "get",
        "/auth/me",
        "any",
        false,
        "Current user, CSRF token, permissions",
    ),
    ("post", "/auth/logout", "any", false, "End the session"),
    ("get", "/openapi.json", "view", false, "This document"),
    (
        "get",
        "/dashboard",
        "view",
        false,
        "Queue counts, backlogs, GPU mode, revisit banner",
    ),
    (
        "get",
        "/review-load",
        "view",
        false,
        "Weekly review effort and the G-16 trigger",
    ),
    (
        "post",
        "/review-load/banner/dismiss",
        "dismiss_banner",
        false,
        "Dismiss the revisit banner for this week",
    ),
    (
        "get",
        "/queue/assessments",
        "view",
        false,
        "Assessments in review, by review priority",
    ),
    (
        "post",
        "/queue/assessments/{entity_id}/lock",
        "claim_item",
        false,
        "Claim or extend the soft lock",
    ),
    (
        "delete",
        "/queue/assessments/{entity_id}/lock",
        "claim_item",
        false,
        "Release the soft lock",
    ),
    ("get", "/results", "view", false, "Results map"),
    (
        "get",
        "/results/next-unreviewed",
        "view",
        false,
        "Next result in review order",
    ),
    (
        "get",
        "/entities/{id}",
        "view",
        false,
        "Entity with aliases, IDs, assessments, disputes, tips",
    ),
    (
        "patch",
        "/entities/{id}",
        "decide_merge",
        true,
        "Edit disambiguation, scope, hidden",
    ),
    (
        "get",
        "/entities/{id}/review",
        "view",
        false,
        "Review bundle",
    ),
    (
        "get",
        "/entities/{id}/history",
        "view",
        false,
        "Tier history including unpublished rows",
    ),
    (
        "post",
        "/entities/{id}/reanalyse",
        "reanalyse",
        false,
        "Enqueue analysis.run",
    ),
    (
        "post",
        "/entities/{id}/rescore",
        "reanalyse",
        false,
        "Enqueue assessment.score",
    ),
    (
        "get",
        "/assessments/{id}",
        "view",
        false,
        "One assessment in full",
    ),
    (
        "post",
        "/assessments/{id}/override",
        "override",
        true,
        "Set a tier override",
    ),
    (
        "delete",
        "/assessments/{id}/override",
        "override",
        true,
        "Clear the tier override",
    ),
    (
        "post",
        "/assessments/{id}/approve",
        "publish",
        true,
        "Approve; publishes, or records a T4 approval",
    ),
    (
        "post",
        "/assessments/{id}/mark-reviewed",
        "publish",
        true,
        "Mark a published result reviewed",
    ),
    (
        "post",
        "/assessments/{id}/send-back",
        "publish",
        true,
        "Clear the first approval",
    ),
    (
        "post",
        "/assessments/{id}/withdraw",
        "unpublish",
        true,
        "Withdraw",
    ),
    (
        "post",
        "/assessments/{id}/republish",
        "republish",
        true,
        "Republish a withdrawn assessment",
    ),
    (
        "post",
        "/assessments/{id}/hold",
        "unpublish",
        true,
        "Set or clear publish_hold",
    ),
    (
        "post",
        "/claims",
        "review_claim",
        false,
        "Add a claim by hand",
    ),
    (
        "get",
        "/claims/rejected-subject",
        "view",
        false,
        "Claims rejected as wrong_subject",
    ),
    (
        "get",
        "/claims/{id}",
        "view",
        false,
        "Claim with source and context",
    ),
    (
        "post",
        "/claims/{id}/review",
        "review_claim",
        true,
        "Approve or reject",
    ),
    (
        "post",
        "/claims/{id}/translation-flag",
        "review_claim",
        true,
        "Hide or restore the translation",
    ),
    (
        "post",
        "/claims/{id}/reclassify",
        "review_claim",
        true,
        "Reject and replace with a corrected claim",
    ),
    (
        "post",
        "/documents/{doc_id}/claims/reject",
        "review_claim",
        false,
        "Reject all pending claims of a document",
    ),
    (
        "post",
        "/documents",
        "review_claim",
        false,
        "Upload a source document by hand",
    ),
    (
        "get",
        "/documents/{doc_id}",
        "view",
        false,
        "Document metadata, versions, chunks",
    ),
    (
        "get",
        "/documents/{doc_id}/chunks/{chunk_id}",
        "view",
        false,
        "Chunk text cut at claim offsets",
    ),
    (
        "get",
        "/documents/{doc_id}/snapshot/rendered",
        "view",
        false,
        "Sanitised snapshot (HTML)",
    ),
    (
        "get",
        "/documents/{doc_id}/snapshot/raw",
        "view",
        false,
        "Snapshot as text/plain attachment",
    ),
    (
        "get",
        "/documents/{doc_id}/snapshot/verify",
        "view",
        false,
        "Compare stored and computed hash",
    ),
    ("get", "/spot-checks", "view", false, "Spot checks"),
    (
        "post",
        "/spot-checks/{id}/answer",
        "review_claim",
        true,
        "Answer a spot check",
    ),
    ("get", "/models", "view", false, "Model versions"),
    ("get", "/models/{version}", "view", false, "Gate report"),
    (
        "post",
        "/models/{version}/approve",
        "approve_model",
        true,
        "Activate a model (step-up)",
    ),
    (
        "post",
        "/models/{version}/reject",
        "approve_model",
        true,
        "Reject a model (step-up)",
    ),
    (
        "get",
        "/merge-candidates",
        "view",
        false,
        "Merge candidates side by side",
    ),
    (
        "post",
        "/merge-candidates/{id}/decide",
        "decide_merge",
        true,
        "Merge, mark distinct or defer",
    ),
    (
        "post",
        "/merges/{merge_log_id}/undo",
        "undo_merge",
        false,
        "Undo a merge",
    ),
    (
        "get",
        "/disputes",
        "view",
        false,
        "Disputes without contact data",
    ),
    (
        "get",
        "/disputes/{id}",
        "view",
        false,
        "Dispute detail without contact data",
    ),
    (
        "post",
        "/disputes/{id}/reveal-contact",
        "reveal_contact",
        false,
        "Reveal the contact address (step-up, audited)",
    ),
    (
        "post",
        "/disputes/{id}/transition",
        "resolve_dispute",
        true,
        "Move a dispute through its state machine",
    ),
    ("get", "/tips", "view", false, "Tips"),
    (
        "post",
        "/tips/bulk-discard",
        "triage_tip",
        false,
        "Discard several tips",
    ),
    (
        "post",
        "/tips/{id}/triage",
        "triage_tip",
        true,
        "Accept or discard a tip",
    ),
    ("get", "/lexicon", "view", false, "Lexicon terms"),
    (
        "post",
        "/lexicon",
        "propose_lexicon",
        false,
        "Create or propose a term",
    ),
    (
        "post",
        "/lexicon/publish",
        "edit_lexicon",
        false,
        "Publish drafts as the next lexicon version",
    ),
    (
        "post",
        "/lexicon/dry-run",
        "propose_lexicon",
        false,
        "Count the chunks a term would match",
    ),
    (
        "patch",
        "/lexicon/{id}",
        "edit_lexicon",
        true,
        "Edit a term",
    ),
    ("get", "/source-domains", "view", false, "Source domains"),
    (
        "patch",
        "/source-domains/{domain}",
        "edit_sources",
        true,
        "Edit reputation, weight, group, enabled",
    ),
    (
        "post",
        "/source-domains/{domain}/rescore",
        "edit_sources",
        false,
        "Re-score affected entities",
    ),
    ("get", "/staff", "manage_staff", false, "Staff users"),
    (
        "post",
        "/staff",
        "manage_staff",
        false,
        "Create a staff user (step-up)",
    ),
    (
        "patch",
        "/staff/{id}",
        "manage_staff",
        true,
        "Change role or active (step-up)",
    ),
    (
        "get",
        "/audit",
        "view_audit",
        false,
        "Audit log, newest first",
    ),
    (
        "get",
        "/audit/verify",
        "export_audit",
        false,
        "Check the hash chain over the newest rows",
    ),
    (
        "get",
        "/audit/export",
        "export_audit",
        false,
        "Audit log as JSON Lines",
    ),
    ("get", "/jobs", "view", false, "Queue depths and dead jobs"),
];

fn path_params(path: &str) -> Vec<Value> {
    path.split('/')
        .filter_map(|seg| seg.strip_prefix('{').and_then(|s| s.strip_suffix('}')))
        .map(|name| json!({ "name": name, "in": "path", "required": true, "schema": { "type": "string" } }))
        .collect()
}

/// Builds the `OpenAPI` 3.1 document.
#[must_use]
pub fn build() -> Value {
    let problem = json!({ "description": "Problem document (RFC 9457)",
        "content": { "application/problem+json": { "schema": { "$ref": "#/components/schemas/Problem" } } } });
    let mut paths: Map<String, Value> = Map::new();
    for (method, path, permission, if_match, summary) in OPERATIONS {
        let mut params = path_params(path);
        let mutating = *method != "get";
        if mutating {
            params.push(json!({ "name": "X-BB-CSRF", "in": "header", "required": true, "schema": { "type": "string" } }));
        }
        if *if_match {
            params.push(json!({ "name": "If-Match", "in": "header", "required": true, "schema": { "type": "string" } }));
        }
        let mut responses = json!({
            "200": { "description": "OK", "content": { "application/json": { "schema": { "type": "object" } } } },
            "401": problem, "403": problem, "404": problem, "422": problem,
        });
        if *if_match {
            responses["412"] = problem.clone();
            responses["428"] = problem.clone();
        }
        if mutating {
            responses["409"] = problem.clone();
        }
        let mut op = json!({
            "summary": summary,
            "operationId": format!("{method}{}", path.replace(['/', '{', '}', '-', '.'], "_")),
            "x-permission": permission,
            "parameters": params,
            "responses": responses,
        });
        if mutating {
            op["requestBody"] = json!({ "required": false, "content": { "application/json": { "schema": { "type": "object" } } } });
        }
        if *permission != "none" {
            op["security"] = json!([{ "session": [] }]);
        }
        let entry = paths.entry((*path).to_owned()).or_insert_with(|| json!({}));
        entry[*method] = op;
    }
    json!({
        "openapi": "3.1.0",
        "info": { "title": "The Blacklist admin API", "version": "1",
                  "description": "Staff console API. Non-GET requests need the session cookie and X-BB-CSRF." },
        "servers": [{ "url": super::BASE }],
        "paths": paths,
        "components": {
            "securitySchemes": { "session": { "type": "apiKey", "in": "cookie", "name": "__Host-bb_admin" } },
            "schemas": { "Problem": { "type": "object", "properties": {
                "type": { "type": "string" }, "title": { "type": "string" }, "status": { "type": "integer" },
                "detail": { "type": "string" }, "code": { "type": "string" },
                "errors": { "type": "array", "items": { "type": "object" } } } } },
        },
    })
}

/// `GET /openapi.json`
pub async fn document(Extension(actor): Extension<Actor>) -> ApiResult<Json<Value>> {
    actor.require(Permission::View)?;
    Ok(Json(build()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_lists_every_operation() {
        let doc = build();
        let count: usize = doc["paths"].as_object().map_or(0, |p| {
            p.values().filter_map(Value::as_object).map(Map::len).sum()
        });
        assert_eq!(count, OPERATIONS.len());
        assert!(
            doc["paths"]["/assessments/{id}/approve"]["post"]["parameters"]
                .as_array()
                .is_some_and(|p| p.iter().any(|x| x["name"] == "If-Match"))
        );
    }

    #[test]
    fn permissions_are_known() {
        let known: Vec<&str> = Permission::ALL.iter().map(|p| p.as_str()).collect();
        for (_, path, permission, _, _) in OPERATIONS {
            assert!(
                matches!(*permission, "none" | "any") || known.contains(permission),
                "{path}: {permission}"
            );
        }
    }
}

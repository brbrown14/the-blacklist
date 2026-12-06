//! The `OpenAPI` 3.1 description of the public API, served at
//! `/api/v1/openapi.json` and printed by `bb-api --openapi`.
//!
//! DEVIATION: the document is written by hand as a JSON value instead of
//! being derived with `utoipa` annotations. The handlers build their bodies
//! with `serde_json::json!`, so there are no response types to derive from;
//! the test below keeps the path list equal to the router's.

use serde_json::{json, Map, Value};

/// Paths of the public API below `/api/v1`, with their methods. The router
/// in `public::router` mounts exactly these.
pub const PATHS: &[(&str, &str)] = &[
    ("get", "/bands"),
    ("get", "/bands/{id}"),
    ("get", "/bands/{id}/evidence"),
    ("get", "/bands/{id}/graph"),
    ("get", "/bands/{id}/history"),
    ("post", "/bands/{id}/request-analysis"),
    ("post", "/disputes"),
    ("get", "/disputes/{public_ref}"),
    ("post", "/tips"),
    ("get", "/sources/{doc_id}"),
    ("get", "/challenge"),
    ("get", "/meta"),
    ("get", "/openapi.json"),
];

fn schema_ref(name: &str) -> Value {
    json!({"$ref": format!("#/components/schemas/{name}")})
}

fn nullable(schema: Value) -> Value {
    json!({"anyOf": [schema, {"type": "null"}]})
}

fn string() -> Value {
    json!({"type": "string"})
}

fn uuid() -> Value {
    json!({"type": "string", "format": "uuid"})
}

fn date_time() -> Value {
    json!({"type": "string", "format": "date-time"})
}

fn integer() -> Value {
    json!({"type": "integer"})
}

fn boolean() -> Value {
    json!({"type": "boolean"})
}

fn array(items: Value) -> Value {
    json!({"type": "array", "items": items})
}

/// An object schema; every listed property is required.
fn object(props: &[(&str, Value)]) -> Value {
    let mut map = Map::new();
    let mut required = Vec::with_capacity(props.len());
    for (name, schema) in props {
        map.insert((*name).to_owned(), schema.clone());
        required.push(Value::String((*name).to_owned()));
    }
    json!({"type": "object", "properties": map, "required": required})
}

fn path_param(name: &str, schema: Value) -> Value {
    json!({"name": name, "in": "path", "required": true, "schema": schema})
}

fn query_param(name: &str, schema: Value, description: &str) -> Value {
    json!({"name": name, "in": "query", "required": false, "schema": schema, "description": description})
}

fn json_body(schema: Value) -> Value {
    json!({"application/json": {"schema": schema}})
}

fn problem(description: &str) -> Value {
    json!({"description": description, "content": {"application/problem+json": {"schema": schema_ref("Problem")}}})
}

/// One operation. `ok` is `(status, description, schema)`; `errors` are the
/// problem statuses beyond 429 and 503, which every operation can return.
fn operation(
    id: &str,
    summary: &str,
    params: Vec<Value>,
    request: Option<Value>,
    ok: (&str, &str, Value),
    errors: &[(&str, &str)],
) -> Value {
    let mut responses = Map::new();
    responses.insert(
        ok.0.to_owned(),
        json!({"description": ok.1, "content": json_body(ok.2)}),
    );
    for (status, description) in errors {
        responses.insert((*status).to_owned(), problem(description));
    }
    responses.insert(
        "429".to_owned(),
        problem("Rate limit reached; see Retry-After."),
    );
    responses.insert(
        "503".to_owned(),
        problem("Temporarily unavailable; see Retry-After."),
    );
    let mut op = json!({"operationId": id, "summary": summary, "parameters": params, "responses": responses});
    if let Some(schema) = request {
        op["requestBody"] = json!({"required": true, "content": json_body(schema)});
    }
    op
}

fn challenge_header() -> Value {
    json!({
        "name": "X-BB-Challenge",
        "in": "header",
        "required": false,
        "schema": {"type": "string"},
        "description": "`<challenge>.<nonce>` from GET /challenge; required while proof of work is enforced.",
    })
}

fn schemas() -> Value {
    let tier = json!({"type": "integer", "minimum": 0, "maximum": 4});
    let state = json!({"type": "string", "enum": ["none", "pending", "published"]});
    let band_ref = object(&[("id", uuid()), ("name", string()), ("slug", string())]);
    json!({
        "Problem": {
            "type": "object",
            "description": "RFC 9457 problem document.",
            "properties": {
                "type": {"type": "string", "format": "uri"},
                "title": string(),
                "status": integer(),
                "detail": string(),
                "instance": string(),
                "request_id": string(),
                "errors": array(object(&[("field", string()), ("code", string()), ("message", string())])),
            },
            "required": ["type", "title", "status"],
        },
        "BandRef": band_ref,
        "SearchItem": object(&[
            ("id", uuid()),
            ("name", string()),
            ("slug", string()),
            ("matched_alias", nullable(string())),
            ("disambiguation", nullable(string())),
            ("country", nullable(string())),
            ("begin_year", nullable(integer())),
            ("end_year", nullable(integer())),
            ("analysis_state", state.clone()),
            ("state_label", nullable(string())),
            ("tier", nullable(tier.clone())),
            ("tier_label", nullable(string())),
            ("reviewed", boolean()),
            ("same_name_count", integer()),
        ]),
        "SearchPage": object(&[("items", array(schema_ref("SearchItem"))), ("next_cursor", nullable(string()))]),
        "Assessment": object(&[
            ("id", uuid()),
            ("tier", tier.clone()),
            ("tier_label", string()),
            ("tier_meaning", string()),
            ("confidence", json!({"type": "number"})),
            ("confidence_band", string()),
            ("reviewed", boolean()),
            ("published_at", nullable(date_time())),
            ("under_dispute", boolean()),
            ("summary", nullable(string())),
            ("claim_counts", json!({"type": "object", "additionalProperties": true})),
            ("cited_documents", integer()),
            ("basis", json!({})),
            ("coverage", json!({})),
            ("temporal", json!({"type": "object", "additionalProperties": true})),
            ("versions", json!({"type": "object", "additionalProperties": true})),
        ]),
        "Band": object(&[
            ("id", uuid()),
            ("name", string()),
            ("slug", string()),
            ("aliases", array(object(&[("alias", string()), ("script", nullable(string())), ("kind", string())]))),
            ("disambiguation", nullable(string())),
            ("country", nullable(string())),
            ("begin_year", nullable(integer())),
            ("end_year", nullable(integer())),
            ("same_name", array(json!({"type": "object", "additionalProperties": true}))),
            ("external_links", array(object(&[("source", string()), ("url", string())]))),
            ("analysis_state", state),
            ("state_label", nullable(string())),
            ("state_meaning", nullable(string())),
            ("assessment", nullable(schema_ref("Assessment"))),
        ]),
        "Claim": {
            "type": "object",
            "additionalProperties": true,
            "properties": {
                "claim_id": uuid(),
                "claim_type": string(),
                "polarity": string(),
                "role": string(),
                "quote": string(),
                "quote_lang": nullable(string()),
                "translation": nullable(string()),
                "translation_kind": nullable(string()),
                "translation_model": nullable(string()),
                "event_date": nullable(json!({"type": "string", "format": "date"})),
                "event_precision": nullable(string()),
                "effective_date": nullable(json!({"type": "string", "format": "date"})),
                "effective_precision": nullable(string()),
                "effective_source": nullable(string()),
                "attributed_to": nullable(string()),
                "related_entity": nullable(schema_ref("BandRef")),
                "human_reviewed": boolean(),
            },
            "required": ["claim_id", "claim_type", "polarity", "quote"],
        },
        "EvidencePage": {
            "type": "object",
            "additionalProperties": true,
            "properties": {"items": array(schema_ref("Claim")), "next_cursor": nullable(string())},
            "required": ["items", "next_cursor"],
        },
        "Graph": {
            "type": "object",
            "additionalProperties": true,
            "properties": {
                "nodes": array(json!({"type": "object", "additionalProperties": true})),
                "edges": array(json!({"type": "object", "additionalProperties": true})),
            },
            "required": ["nodes", "edges"],
        },
        "History": {
            "type": "object",
            "additionalProperties": true,
            "properties": {"items": array(json!({"type": "object", "additionalProperties": true}))},
            "required": ["items"],
        },
        "Source": object(&[
            ("doc_id", uuid()),
            ("url", string()),
            ("domain", nullable(string())),
            ("title", nullable(string())),
            ("language", nullable(string())),
            ("reputation", json!({})),
            ("published_at", nullable(date_time())),
            ("archived_at", date_time()),
            ("content_sha256", string()),
            ("still_latest", boolean()),
            ("excerpts", array(object(&[
                ("claim_id", uuid()),
                ("before", string()),
                ("quote", string()),
                ("after", string()),
                ("heading_path", json!({})),
            ]))),
            ("cited_by", array(schema_ref("BandRef"))),
        ]),
        "Challenge": object(&[
            ("challenge", string()),
            ("algorithm", json!({"type": "string", "enum": ["sha256-leading-zero-bits"]})),
            ("difficulty", integer()),
            ("expires_at", date_time()),
            ("required", boolean()),
        ]),
        "AnalysisRequested": object(&[
            ("analysis_state", json!({"type": "string", "enum": ["pending"]})),
            ("message", string()),
        ]),
        "NewDispute": {
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "entity_id": uuid(),
                "assessment_id": uuid(),
                "claim_ids": {"type": "array", "items": uuid(), "maxItems": 20},
                "claimant_role": {"type": "string", "enum": ["band_member", "representative", "third_party"]},
                "contact_email": nullable(json!({"type": "string", "format": "email"})),
                "body": {"type": "string", "minLength": 50, "maxLength": 5000},
                "evidence_urls": {"type": "array", "items": {"type": "string", "format": "uri"}, "maxItems": 10},
                "consent": {"type": "boolean", "const": true},
                "website": {"type": "string", "description": "Leave empty."},
            },
            "required": ["entity_id", "assessment_id", "claimant_role", "body", "consent"],
        },
        "DisputeCreated": object(&[
            ("public_ref", string()),
            ("status", string()),
            ("sla_due_at", date_time()),
            ("status_url", string()),
        ]),
        "DisputeStatus": object(&[
            ("public_ref", string()),
            ("status", string()),
            ("created_at", date_time()),
            ("sla_due_at", nullable(date_time())),
            ("resolved_at", nullable(date_time())),
            ("resolution_summary", nullable(string())),
        ]),
        "NewTip": {
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "entity_id": nullable(uuid()),
                "entity_name": nullable(json!({"type": "string", "maxLength": 200})),
                "url": {"type": "string", "format": "uri"},
                "note": nullable(json!({"type": "string", "maxLength": 1000})),
                "website": {"type": "string", "description": "Leave empty."},
            },
            "required": ["url"],
        },
        "TipReceived": object(&[("received", boolean())]),
        "Meta": {
            "type": "object",
            "additionalProperties": true,
            "properties": {
                "tiers": array(object(&[
                    ("tier", tier),
                    ("label", string()),
                    ("short", string()),
                    ("requires_review", boolean()),
                ])),
                "states": {"type": "object", "additionalProperties": true},
                "claim_types": array(object(&[("type", string()), ("label", string())])),
                "wording_version": integer(),
                "change_causes": array(object(&[("cause", string()), ("label", string())])),
                "method_status": {"type": "string", "enum": ["provisional", "reviewed"]},
                "stats": nullable(json!({"type": "object", "additionalProperties": true})),
                "methodology_version": string(),
                "excluded_sources": array(string()),
                "texts": {"type": "object", "additionalProperties": {"type": "string"}},
            },
            "required": ["tiers", "claim_types", "wording_version", "change_causes", "method_status", "methodology_version", "excluded_sources"],
        },
    })
}

fn operation_for(method: &str, path: &str) -> Value {
    let id = || path_param("id", uuid());
    let moved = ("308", "The band was merged into another; follow Location.");
    let not_found = ("404", "No such resource.");
    let invalid = ("422", "A parameter or field is invalid.");
    let cursor = || query_param("cursor", string(), "Opaque cursor from the previous page.");
    let limit = || {
        query_param(
            "limit",
            json!({"type": "integer", "minimum": 1}),
            "Page size.",
        )
    };
    match (method, path) {
        ("get", "/bands") => operation(
            "searchBands",
            "Search bands by name",
            vec![
                json!({"name": "q", "in": "query", "required": true, "schema": {"type": "string", "minLength": 2, "maxLength": 100}}),
                limit(),
                cursor(),
                query_param(
                    "country",
                    json!({"type": "string", "minLength": 2, "maxLength": 2}),
                    "ISO 3166-1 alpha-2.",
                ),
            ],
            None,
            ("200", "One page of results.", schema_ref("SearchPage")),
            &[("400", "Malformed request."), invalid],
        ),
        ("get", "/bands/{id}") => operation(
            "getBand",
            "A band and its published assessment",
            vec![id()],
            None,
            ("200", "The band.", schema_ref("Band")),
            &[moved, not_found],
        ),
        ("get", "/bands/{id}/evidence") => operation(
            "getBandEvidence",
            "The cited claims of the published assessment",
            vec![
                id(),
                limit(),
                cursor(),
                query_param("type", string(), "Claim type filter."),
                query_param("polarity", string(), "Polarity filter."),
            ],
            None,
            ("200", "One page of claims.", schema_ref("EvidencePage")),
            &[("400", "Malformed request."), moved, not_found, invalid],
        ),
        ("get", "/bands/{id}/graph") => operation(
            "getBandGraph",
            "Documented associations around a band",
            vec![
                id(),
                query_param(
                    "depth",
                    json!({"type": "integer", "minimum": 1, "maximum": 2}),
                    "Hops from the band.",
                ),
                query_param("kinds", string(), "Comma-separated edge kinds."),
            ],
            None,
            ("200", "Nodes and edges.", schema_ref("Graph")),
            &[moved, not_found, invalid],
        ),
        ("get", "/bands/{id}/history") => operation(
            "getBandHistory",
            "How the published tier changed over time",
            vec![id()],
            None,
            ("200", "Tier history.", schema_ref("History")),
            &[moved, not_found],
        ),
        ("post", "/bands/{id}/request-analysis") => operation(
            "requestAnalysis",
            "Ask for a band to be analysed",
            vec![id(), challenge_header()],
            None,
            ("202", "Recorded.", schema_ref("AnalysisRequested")),
            &[
                moved,
                not_found,
                ("409", "Analysed recently."),
                ("422", "The challenge is invalid."),
                ("428", "A challenge is required."),
            ],
        ),
        ("post", "/disputes") => operation(
            "createDispute",
            "Dispute a published rating",
            vec![challenge_header()],
            Some(schema_ref("NewDispute")),
            ("201", "Dispute opened.", schema_ref("DisputeCreated")),
            &[
                ("400", "Malformed JSON."),
                ("413", "Body too large."),
                ("415", "Not JSON."),
                invalid,
                ("428", "A challenge is required."),
            ],
        ),
        ("get", "/disputes/{public_ref}") => operation(
            "getDisputeStatus",
            "Status of a dispute, for the holder of its reference",
            vec![path_param("public_ref", string())],
            None,
            ("200", "The status.", schema_ref("DisputeStatus")),
            &[not_found],
        ),
        ("post", "/tips") => operation(
            "createTip",
            "Point the editors to a source",
            vec![challenge_header()],
            Some(schema_ref("NewTip")),
            ("202", "Received.", schema_ref("TipReceived")),
            &[
                ("400", "Malformed JSON."),
                ("413", "Body too large."),
                ("415", "Not JSON."),
                invalid,
                ("428", "A challenge is required."),
            ],
        ),
        ("get", "/sources/{doc_id}") => operation(
            "getSource",
            "The record of an archived source and the excerpts cited from it",
            vec![path_param("doc_id", uuid())],
            None,
            ("200", "The source record.", schema_ref("Source")),
            &[not_found],
        ),
        ("get", "/challenge") => operation(
            "getChallenge",
            "A proof-of-work challenge for the forms",
            vec![
                query_param(
                    "for",
                    json!({"type": "string", "enum": ["request-analysis", "tips", "disputes"]}),
                    "The form.",
                ),
                query_param("entity_id", uuid(), "The band the form is about."),
            ],
            None,
            ("200", "A challenge.", schema_ref("Challenge")),
            &[invalid],
        ),
        ("get", "/meta") => operation(
            "getMeta",
            "Taxonomy, wording, versions and coverage statistics",
            Vec::new(),
            None,
            ("200", "Site metadata.", schema_ref("Meta")),
            &[],
        ),
        _ => operation(
            "getOpenApi",
            "This document",
            Vec::new(),
            None,
            ("200", "OpenAPI 3.1 document.", json!({"type": "object"})),
            &[],
        ),
    }
}

/// The `OpenAPI` 3.1 document of the public API. `public_origin` is the
/// absolute origin of the public site; empty gives a relative server URL.
#[must_use]
pub fn document(public_origin: &str) -> Value {
    let mut paths = Map::new();
    for (method, path) in PATHS {
        let entry = paths
            .entry((*path).to_owned())
            .or_insert_with(|| Value::Object(Map::new()));
        if let Value::Object(item) = entry {
            item.insert((*method).to_owned(), operation_for(method, path));
        }
    }
    json!({
        "openapi": "3.1.0",
        "info": {
            "title": "The Blacklist public API",
            "version": "1",
            "description": "Read-mostly API of the public site. JSON only; snake_case fields; RFC 3339 UTC timestamps; UUID identifiers. Errors are RFC 9457 problem documents.",
        },
        "servers": [{"url": format!("{}/api/v1", public_origin.trim_end_matches('/'))}],
        "paths": paths,
        "components": {"schemas": schemas()},
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect_refs(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::Object(map) => {
                for (k, child) in map {
                    match (k.as_str(), child) {
                        ("$ref", Value::String(r)) => out.push(r.clone()),
                        _ => collect_refs(child, out),
                    }
                }
            }
            Value::Array(items) => items.iter().for_each(|i| collect_refs(i, out)),
            _ => {}
        }
    }

    #[test]
    fn every_path_has_its_operation_and_every_ref_resolves() {
        let doc = document("https://example.org");
        assert_eq!(doc["servers"][0]["url"], "https://example.org/api/v1");
        let mut ids = Vec::new();
        for (method, path) in PATHS {
            let op = &doc["paths"][*path][*method];
            assert!(op["responses"].is_object(), "{method} {path}");
            ids.push(op["operationId"].as_str().unwrap().to_owned());
        }
        ids.sort();
        let before = ids.len();
        ids.dedup();
        assert_eq!(ids.len(), before, "operation IDs must be unique");
        let mut refs = Vec::new();
        collect_refs(&doc, &mut refs);
        for r in refs {
            let name = r.strip_prefix("#/components/schemas/").unwrap();
            assert!(doc["components"]["schemas"][name].is_object(), "{r}");
        }
        assert_eq!(document("")["servers"][0]["url"], "/api/v1");
    }
}

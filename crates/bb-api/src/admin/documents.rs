//! Source documents: metadata, chunk text cut at claim offsets, the stored
//! snapshot (sanitised, raw, hash check) and manual upload.
//!
//! Snapshot content is hostile input. The rendered view is sanitised to a
//! small tag set with no scripts, styles, images or forms, its links are
//! made inert, and it is served with a sandboxing CSP; the raw view is
//! `text/plain` as an attachment.

use std::collections::{HashMap, HashSet};
use std::io::Read;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use bb_core::ids::{ChunkId, ClaimId, DocId, EntityId};
use bb_core::jobs::{priority, DocParse};
use bb_core::objects::snapshot_key;
use bb_core::version::sha256_hex;
use bb_db::queue::{self, EnqueueOpts};
use bb_db::repo::review::{self, NewManualDoc};
use serde::Deserialize;
use serde_json::{json, Value};
use url::Url;

use super::ctx::{
    clean, invalid, parse_id, parse_time, read_json, record, required_text, Params, Rec,
};
use super::AdminState;
use crate::auth::{Actor, Permission};
use crate::error::{ApiError, ApiResult};

/// Largest manual upload (decoded).
pub const MAX_UPLOAD_BYTES: usize = 25 * 1024 * 1024;
/// Body limit of the upload route (base64 inflates by a third).
pub const MAX_UPLOAD_BODY: usize = 36 * 1024 * 1024;
/// Most bytes of a snapshot that are decompressed for a view.
const MAX_VIEW_BYTES: u64 = 8 * 1024 * 1024;
/// Most bytes of a snapshot that are decompressed for the hash check.
const MAX_VERIFY_BYTES: u64 = 256 * 1024 * 1024;
/// Connector name recorded on manual uploads; it selects the HTML/text parser.
const UPLOAD_CONNECTOR: &str = "generic_html";

/// Cuts a chunk at claim quote offsets into `(text, claim)` segments. Spans
/// that are out of range, off a character boundary or overlap an earlier
/// span are skipped, so the segments always concatenate to the chunk.
#[must_use]
pub fn cut_segments<'a>(
    text: &'a str,
    spans: &[(ClaimId, i32, i32)],
) -> Vec<(&'a str, Option<ClaimId>)> {
    let mut sorted: Vec<(usize, usize, ClaimId)> = spans
        .iter()
        .filter_map(|(id, s, e)| Some((usize::try_from(*s).ok()?, usize::try_from(*e).ok()?, *id)))
        .filter(|(s, e, _)| {
            s < e && *e <= text.len() && text.is_char_boundary(*s) && text.is_char_boundary(*e)
        })
        .collect();
    sorted.sort_by_key(|(s, e, _)| (*s, std::cmp::Reverse(*e)));
    let mut out = Vec::new();
    let mut cursor = 0usize;
    for (s, e, id) in sorted {
        if s < cursor {
            continue;
        }
        if s > cursor {
            out.push((&text[cursor..s], None));
        }
        out.push((&text[s..e], Some(id)));
        cursor = e;
    }
    if cursor < text.len() {
        out.push((&text[cursor..], None));
    }
    out
}

/// Sanitises snapshot HTML for the sandboxed preview: structural and text
/// tags only, no attributes except `href`, and every link made inert.
// UNVERIFIED: ammonia 4 `Builder::{default, rm_tags, generic_attributes,
// tag_attributes, url_schemes, link_rel, strip_comments, clean}`.
// DEVIATION: styles and images are dropped entirely rather than rewritten;
// the preview is for reading the text around a quote, and anything that
// could load a remote resource is one less thing to get wrong.
#[must_use]
pub fn sanitise_html(html: &str) -> String {
    let mut b = ammonia::Builder::default();
    b.rm_tags(["img"])
        .generic_attributes(HashSet::new())
        .tag_attributes(HashMap::from([("a", HashSet::from(["href"]))]))
        .url_schemes(HashSet::from(["http", "https"]))
        .link_rel(None)
        .strip_comments(true);
    b.clean(html)
        .to_string()
        .replace("<a href=\"", "<a data-href=\"")
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Decompresses a zstd snapshot, reading at most `cap` bytes. The flag says
/// whether the body was cut off.
fn decompress(compressed: &[u8], cap: u64) -> ApiResult<(Vec<u8>, bool)> {
    // UNVERIFIED: `zstd::stream::read::Decoder::new(impl Read)` (zstd 0.13).
    let decoder = zstd::stream::read::Decoder::new(compressed)
        .map_err(|e| ApiError::internal(format!("snapshot is not a zstd stream: {e}")))?;
    let mut out = Vec::new();
    decoder
        .take(cap + 1)
        .read_to_end(&mut out)
        .map_err(|e| ApiError::internal(format!("snapshot decompression failed: {e}")))?;
    let truncated = u64::try_from(out.len()).unwrap_or(u64::MAX) > cap;
    if truncated {
        out.truncate(usize::try_from(cap).unwrap_or(usize::MAX));
    }
    Ok((out, truncated))
}

async fn load_snapshot(
    st: &AdminState,
    doc_id: DocId,
    cap: u64,
) -> ApiResult<(review::SnapshotInfo, Vec<u8>, bool)> {
    let info = {
        let mut conn = st.conn().await?;
        review::snapshot_info(&mut conn, doc_id)
            .await?
            .ok_or_else(|| ApiError::not_found("No document has this ID."))?
    };
    let compressed = st
        .app
        .buckets
        .snapshots
        .get(&info.snapshot_key)
        .await
        .map_err(|e| match e {
            bb_core::Error::NotFound(_) => {
                ApiError::gone("The snapshot of this document is no longer stored.")
            }
            other => ApiError::from(other),
        })?;
    let (body, truncated) = decompress(&compressed, cap)?;
    Ok((info, body, truncated))
}

/// `GET /documents/{doc_id}`
pub async fn detail(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(doc_id): Path<String>,
) -> ApiResult<Json<Value>> {
    actor.require(Permission::View)?;
    let id: DocId = parse_id(&doc_id, "document")?;
    let mut conn = st.conn().await?;
    let body = review::document_json(&mut conn, id)
        .await?
        .ok_or_else(|| ApiError::not_found("No document has this ID."))?;
    Ok(Json(body))
}

/// `GET /documents/{doc_id}/chunks/{chunk_id}?highlight=claim_id`
pub async fn chunk(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path((doc_id, chunk_id)): Path<(String, String)>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    actor.require(Permission::View)?;
    let doc_id: DocId = parse_id(&doc_id, "document")?;
    let chunk_id: ChunkId = parse_id(&chunk_id, "chunk")?;
    let highlight = Params(q).parse::<ClaimId>("highlight")?;
    let mut conn = st.conn().await?;
    let chunk = review::chunk_text(&mut conn, chunk_id)
        .await?
        .filter(|c| c.doc_id == doc_id)
        .ok_or_else(|| ApiError::not_found("This document has no such chunk."))?;
    let spans = review::claim_spans_on_chunk(&mut conn, chunk_id, highlight).await?;
    let segments: Vec<Value> = cut_segments(&chunk.text, &spans)
        .into_iter()
        .map(|(text, claim)| match claim {
            Some(c) => json!({ "text": text, "claim_id": c }),
            None => json!({ "text": text }),
        })
        .collect();
    Ok(Json(json!({
        "chunk_id": chunk_id,
        "doc_id": doc_id,
        "seq": chunk.seq,
        "lang": chunk.lang,
        "heading_path": chunk.heading_path,
        "segments": segments,
    })))
}

fn with_headers(mut resp: Response, pairs: &[(header::HeaderName, &'static str)]) -> Response {
    for (name, value) in pairs {
        resp.headers_mut()
            .insert(name.clone(), HeaderValue::from_static(value));
    }
    resp
}

/// `GET /documents/{doc_id}/snapshot/rendered`
pub async fn snapshot_rendered(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(doc_id): Path<String>,
) -> ApiResult<Response> {
    actor.require(Permission::View)?;
    let id: DocId = parse_id(&doc_id, "document")?;
    let (info, body, truncated) = load_snapshot(&st, id, MAX_VIEW_BYTES).await?;
    let text = String::from_utf8_lossy(&body);
    let is_html = info
        .content_type
        .as_deref()
        .is_some_and(|c| c.to_ascii_lowercase().contains("html"))
        || text.trim_start().starts_with('<');
    let inner = if is_html {
        sanitise_html(&text)
    } else {
        format!("<pre>{}</pre>", escape_html(&text))
    };
    let notice = if truncated {
        "<p><em>This preview is cut off; the snapshot is larger.</em></p>"
    } else {
        ""
    };
    let page = format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>Snapshot</title></head><body>{notice}{inner}</body></html>"
    );
    Ok(with_headers(
        page.into_response(),
        &[
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CONTENT_SECURITY_POLICY, "default-src 'none'; sandbox; frame-ancestors 'self'; base-uri 'none'; form-action 'none'"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
    ))
}

/// `GET /documents/{doc_id}/snapshot/raw`
pub async fn snapshot_raw(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(doc_id): Path<String>,
) -> ApiResult<Response> {
    actor.require(Permission::View)?;
    let id: DocId = parse_id(&doc_id, "document")?;
    let (_, body, _) = load_snapshot(&st, id, MAX_VIEW_BYTES).await?;
    let text = String::from_utf8_lossy(&body).into_owned();
    let mut resp = with_headers(
        text.into_response(),
        &[
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
    );
    if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{id}.txt\"")) {
        resp.headers_mut().insert(header::CONTENT_DISPOSITION, v);
    }
    Ok(resp)
}

/// `GET /documents/{doc_id}/snapshot/verify`
pub async fn snapshot_verify(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    Path(doc_id): Path<String>,
) -> ApiResult<Json<Value>> {
    actor.require(Permission::View)?;
    let id: DocId = parse_id(&doc_id, "document")?;
    let (info, body, truncated) = load_snapshot(&st, id, MAX_VERIFY_BYTES).await?;
    let stored = hex::encode(&info.content_hash);
    let computed = sha256_hex(&body);
    Ok(Json(
        json!({ "stored_hash": stored, "computed_hash": computed, "match": !truncated && stored == computed }),
    ))
}

#[derive(Debug, Default, Deserialize)]
struct UploadBody {
    url: Option<String>,
    content_base64: Option<String>,
    content_type: Option<String>,
    title: Option<String>,
    language: Option<String>,
    published_at: Option<String>,
    entity_id: Option<String>,
    note: Option<String>,
}

/// Canonical form of an uploaded document's URL: no fragment, lower-case
/// host (the URL parser does that), no trailing slash on a bare path.
// DEVIATION: the crawler's canonicaliser lives in a crate the API does not
// depend on; this covers what matters for matching re-uploads.
#[must_use]
pub fn canonical_url(url: &Url) -> String {
    let mut u = url.clone();
    u.set_fragment(None);
    let s = u.to_string();
    if u.query().is_none() && u.path() != "/" {
        s.trim_end_matches('/').to_owned()
    } else {
        s
    }
}

/// `POST /documents`: manual upload of a source document
/// (`access_basis = 'manual_upload'`). JSON body with the file in
/// `content_base64`.
pub async fn upload(
    State(st): State<AdminState>,
    Extension(actor): Extension<Actor>,
    body: Bytes,
) -> ApiResult<Response> {
    actor.require(Permission::ReviewClaim)?;
    let input: UploadBody = read_json(&body)?;
    drop(body);
    let note = required_text("note", input.note.as_deref(), 5)?;
    let url = clean(input.url.as_deref())
        .and_then(|u| Url::parse(&u).ok())
        .filter(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
        .ok_or_else(|| {
            invalid(
                "url",
                "invalid",
                "Give the http(s) URL the document came from.",
            )
        })?;
    let domain = url
        .host_str()
        .unwrap_or_default()
        .trim_start_matches("www.")
        .to_ascii_lowercase();
    let raw = input
        .content_base64
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let content = raw.and_then(|b| STANDARD.decode(b).ok()).ok_or_else(|| {
        invalid(
            "content_base64",
            "invalid",
            "Send the file as standard base64.",
        )
    })?;
    if content.is_empty() || content.len() > MAX_UPLOAD_BYTES {
        return Err(invalid(
            "content_base64",
            "size",
            "The file must be between 1 byte and 25 MiB.",
        ));
    }
    let entity_id: Option<EntityId> = match clean(input.entity_id.as_deref()) {
        None => None,
        Some(e) => Some(
            e.parse()
                .map_err(|_| invalid("entity_id", "invalid", "This is not an entity ID."))?,
        ),
    };
    let published_at = match clean(input.published_at.as_deref()) {
        None => None,
        Some(p) => Some(parse_time(&p).ok_or_else(|| {
            invalid(
                "published_at",
                "invalid",
                "Use an RFC 3339 time or YYYY-MM-DD.",
            )
        })?),
    };
    let language = clean(input.language.as_deref());
    if language.as_deref().is_some_and(|l| l.len() > 16) {
        return Err(invalid("language", "invalid", "Use a BCP 47 language tag."));
    }

    let sha = sha256_hex(&content);
    let content_hash = hex::decode(&sha).map_err(ApiError::internal)?;
    let key = snapshot_key(&sha);
    // UNVERIFIED: `zstd::encode_all(impl Read, level)` (zstd 0.13).
    let compressed = zstd::encode_all(content.as_slice(), 9)
        .map_err(|e| ApiError::internal(format!("zstd encode: {e}")))?;
    let snapshot_bytes = i64::try_from(compressed.len()).unwrap_or(i64::MAX);
    // Content-addressed and idempotent; if the transaction below fails, the
    // unreferenced object is collected by `maint.snapshot_gc`.
    st.app
        .buckets
        .snapshots
        .put_if_absent(&key, Bytes::from(compressed))
        .await?;

    let now = st.now();
    let id = DocId::new();
    let doc = NewManualDoc {
        id,
        url: url.to_string(),
        url_canonical: canonical_url(&url),
        domain,
        connector: UPLOAD_CONNECTOR.to_owned(),
        at: now,
        content_type: clean(input.content_type.as_deref()),
        content_hash,
        snapshot_key: key,
        snapshot_bytes,
        language,
        title: clean(input.title.as_deref()),
        published_at,
        uploaded_by: actor.id(),
        entity_id,
    };
    let mut tx = st.begin().await?;
    if let Some(e) = entity_id {
        if bb_db::repo::entity::get(&mut tx, e).await?.is_none() {
            return Err(invalid("entity_id", "unknown", "No entity has this ID."));
        }
    }
    review::insert_manual_doc(&mut tx, &doc).await?;
    let job = queue::enqueue(
        &mut tx,
        &DocParse { v: 1, doc_id: id },
        EnqueueOpts::priority(priority::STAFF),
    )
    .await?;
    let mut rec = Rec::new("source_doc.manual_upload", "source_doc")
        .id(id.0)
        .reason(Some(note))
        .after(json!({ "url": doc.url, "domain": doc.domain, "content_hash": sha, "bytes": content.len(), "job_id": job }));
    if let Some(e) = entity_id {
        rec = rec.entity(e);
    }
    record(&mut tx, &actor, now, rec).await?;
    bb_db::commit(tx).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "doc_id": id, "content_hash": sha, "job_id": job })),
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_cover_the_chunk() {
        let text = "aé the quote, and another one.";
        let (a, b) = (ClaimId::new(), ClaimId::new());
        // "the quote" = bytes 4..13, "another" = bytes 19..26; one span sits inside "é".
        let spans = vec![
            (b, 19, 26),
            (a, 4, 13),
            (ClaimId::new(), 2, 5),
            (ClaimId::new(), 6, 9),
            (ClaimId::new(), 5, 500),
        ];
        let segs = cut_segments(text, &spans);
        let joined: String = segs.iter().map(|(t, _)| *t).collect();
        assert_eq!(joined, text);
        assert_eq!(segs[1], ("the quote", Some(a)));
        assert_eq!(segs[3], ("another", Some(b)));
        assert_eq!(segs.iter().filter(|(_, c)| c.is_some()).count(), 2);
        assert_eq!(cut_segments(text, &[]), vec![(text, None)]);
    }

    #[test]
    fn sanitiser_removes_active_content() {
        let dirty = "<p onclick=\"x()\">Hi <a href=\"https://example.org/a\" target=\"_blank\">link</a>\
                     <script>alert(1)</script><img src=\"https://t.example/p.gif\"><style>p{}</style></p>";
        let clean = sanitise_html(dirty);
        assert!(!clean.contains("script"));
        assert!(!clean.contains("onclick"));
        assert!(!clean.contains("<img"));
        assert!(!clean.contains(" href="));
        assert!(clean.contains("data-href=\"https://example.org/a\""));
        assert!(clean.contains("Hi "));
    }

    #[test]
    fn canonical_urls() {
        let u = |s: &str| Url::parse(s).map(|u| canonical_url(&u)).unwrap_or_default();
        assert_eq!(u("https://Example.org/a/b/#top"), "https://example.org/a/b");
        assert_eq!(u("https://example.org/"), "https://example.org/");
        assert_eq!(
            u("https://example.org/a?x=1#y"),
            "https://example.org/a?x=1"
        );
    }
}

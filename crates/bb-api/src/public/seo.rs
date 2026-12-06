//! The band HTML shell, `robots.txt` and the sitemaps (`seo-prerender.md`).
//!
//! The shell is the SPA's `index.html` with a per-band `<head>`, the
//! `/bands/{id}` payload as bootstrap data and a `<noscript>` line. The tier
//! never appears in the title or in Open Graph text.
//!
//! DEVIATION: the markup is built by string insertion into the shell rather
//! than with an `askama` template: the shell is a build artefact read at
//! start-up, not a compile-time template.

use axum::body::Body;
use axum::extract::{Path, RawQuery, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Extension;
use bb_db::repo::public as repo;
use serde_json::{json, Value};
use uuid::Uuid;

use super::bands::{band_cached, BandOutcome, BAND_CACHE_CONTROL};
use super::cache::{respond, Cached, HTML, TEXT, XML};
use super::http::{permanent_redirect, ts, QueryParams};
use super::identity::ClientInfo;
use super::PublicState;
use crate::error::{ApiError, ApiResult};

/// URLs per sitemap document.
pub const SITEMAP_CHUNK: usize = 10_000;
/// Most band pages listed over all sitemap documents.
const SITEMAP_MAX_ROWS: i64 = 500_000;
const SITEMAP_CACHE_CONTROL: &str = "public, max-age=3600";
const SITE_NAME: &str = "The Blacklist";
const NEUTRAL_DESCRIPTION: &str =
    "Sources, quotations and dates on record for this band, and how they were assessed.";
/// Static pages listed first in the sitemap.
const STATIC_PAGES: &[&str] = &["/", "/methodology", "/about", "/privacy", "/corrections"];
/// User agents of crawlers that collect model-training data. The deployed
/// list is `deploy/caddy/robots.txt`; this copy serves when the API answers.
const AI_CRAWLERS: &[&str] = &[
    "GPTBot",
    "ClaudeBot",
    "anthropic-ai",
    "Google-Extended",
    "CCBot",
    "PerplexityBot",
    "Bytespider",
    "Amazonbot",
    "Applebot-Extended",
    "meta-externalagent",
    "FacebookBot",
    "cohere-ai",
    "Diffbot",
    "Omgilibot",
    "ImagesiftBot",
];

/// Used when `api.web_shell_dir` is empty or unreadable.
const FALLBACK_SHELL: &str = "<!doctype html>\n<html lang=\"en\">\n  <head>\n    <meta charset=\"UTF-8\" />\n    \
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1.0\" />\n    <title>The Blacklist</title>\n  \
</head>\n  <body>\n    <div id=\"root\"></div>\n  </body>\n</html>\n";

/// The `robots` directive of a band page (indexing policy table of
/// `seo-prerender.md`): indexable only when published, checked by a person,
/// not T0 and not under dispute.
#[must_use]
pub fn robots_for(
    state: &str,
    tier: Option<i16>,
    reviewed: bool,
    under_dispute: bool,
) -> &'static str {
    let indexable =
        state == "published" && reviewed && !under_dispute && matches!(tier, Some(1..=4));
    if indexable {
        "index, follow"
    } else {
        "noindex, follow"
    }
}

/// Reads `<dir>/index.html`, the template of the band shell. An empty
/// `dir` or an unreadable file gives the built-in minimal shell.
#[must_use]
pub fn load_shell(dir: &str) -> String {
    if dir.trim().is_empty() {
        return FALLBACK_SHELL.to_owned();
    }
    let path = std::path::Path::new(dir).join("index.html");
    match std::fs::read_to_string(&path) {
        Ok(text) if text.contains("</head>") => text,
        Ok(_) => {
            tracing::warn!(path = %path.display(), "web shell has no </head>; using the built-in shell");
            FALLBACK_SHELL.to_owned()
        }
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, "web shell not readable; using the built-in shell");
            FALLBACK_SHELL.to_owned()
        }
    }
}

/// Escapes text for HTML element content and attribute values.
#[must_use]
pub fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// Escapes serialised JSON for embedding in a `<script>` data block. In
/// valid JSON these characters occur only inside strings, where the `\u`
/// form means the same.
#[must_use]
pub fn escape_json_for_script(json: &str) -> String {
    let mut out = String::with_capacity(json.len() + 16);
    for c in json.chars() {
        match c {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c => out.push(c),
        }
    }
    out
}

/// What the shell of one page says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Head {
    /// `<title>`.
    pub title: String,
    /// `<meta name="description">`.
    pub description: String,
    /// Canonical URL, when the page has one.
    pub canonical: Option<String>,
    /// `robots` directive.
    pub robots: &'static str,
    /// `og:title`.
    pub og_title: String,
    /// Serialised bootstrap JSON (unescaped), if any.
    pub bootstrap: Option<String>,
    /// JSON-LD documents (unescaped serialised JSON).
    pub json_ld: Vec<String>,
    /// Text of the `<noscript>` line.
    pub noscript: String,
}

/// Removes the first `<title>…</title>` of a document.
fn without_title(shell: &str) -> String {
    match (shell.find("<title>"), shell.find("</title>")) {
        (Some(start), Some(end)) if end > start => {
            let mut out = String::with_capacity(shell.len());
            out.push_str(&shell[..start]);
            out.push_str(&shell[end + "</title>".len()..]);
            out
        }
        _ => shell.to_owned(),
    }
}

/// Fills the shell: the head block goes before `</head>`, the bootstrap data
/// and the `<noscript>` line before `</body>`.
#[must_use]
pub fn render_shell(shell: &str, head: &Head) -> String {
    let mut head_block = String::new();
    head_block.push_str(&format!("<title>{}</title>\n", escape_html(&head.title)));
    head_block.push_str(&format!(
        "<meta name=\"description\" content=\"{}\">\n",
        escape_html(&head.description)
    ));
    if let Some(canonical) = &head.canonical {
        head_block.push_str(&format!(
            "<link rel=\"canonical\" href=\"{}\">\n",
            escape_html(canonical)
        ));
        head_block.push_str(&format!(
            "<meta property=\"og:url\" content=\"{}\">\n",
            escape_html(canonical)
        ));
    }
    head_block.push_str(&format!(
        "<meta name=\"robots\" content=\"{}\">\n",
        head.robots
    ));
    head_block.push_str(&format!(
        "<meta property=\"og:title\" content=\"{}\">\n",
        escape_html(&head.og_title)
    ));
    head_block.push_str(&format!(
        "<meta property=\"og:description\" content=\"{NEUTRAL_DESCRIPTION}\">\n"
    ));
    head_block.push_str("<meta property=\"og:type\" content=\"website\">\n");
    head_block.push_str(&format!(
        "<meta property=\"og:site_name\" content=\"{SITE_NAME}\">\n"
    ));
    for doc in &head.json_ld {
        head_block.push_str(&format!(
            "<script type=\"application/ld+json\">{}</script>\n",
            escape_json_for_script(doc)
        ));
    }
    // The web app's `index.html` marks what the server replaces:
    //   <!--bb:head--> … <!--/bb:head-->   the default title, description,
    //                                       robots and og:* tags
    //   <script … id="bb-bootstrap"></script>   the empty bootstrap slot
    //   <!--bb:noscript-->                 the start of its <noscript> text
    // A shell without the markers (the built-in fallback, or an older build)
    // gets the same content inserted before </head> and </body>.
    const HEAD_OPEN: &str = "<!--bb:head-->";
    const HEAD_CLOSE: &str = "<!--/bb:head-->";
    const BOOTSTRAP_SLOT: &str = "<script type=\"application/json\" id=\"bb-bootstrap\"></script>";
    const NOSCRIPT_MARK: &str = "<!--bb:noscript-->";

    let mut doc = match (shell.find(HEAD_OPEN), shell.find(HEAD_CLOSE)) {
        (Some(start), Some(end)) if end > start => {
            format!(
                "{}{head_block}{}",
                &shell[..start],
                &shell[end + HEAD_CLOSE.len()..]
            )
        }
        _ => {
            let base = without_title(shell);
            match base.find("</head>") {
                Some(at) => format!("{}{head_block}{}", &base[..at], &base[at..]),
                None => format!("{head_block}{base}"),
            }
        }
    };

    let mut body_block = String::new();
    if let Some(bootstrap) = &head.bootstrap {
        let filled = format!(
            "<script type=\"application/json\" id=\"bb-bootstrap\">{}</script>",
            escape_json_for_script(bootstrap)
        );
        if doc.contains(BOOTSTRAP_SLOT) {
            doc = doc.replacen(BOOTSTRAP_SLOT, &filled, 1);
        } else {
            body_block.push_str(&filled);
            body_block.push('\n');
        }
    }
    if doc.contains(NOSCRIPT_MARK) {
        doc = doc.replacen(
            NOSCRIPT_MARK,
            &format!("{} ", escape_html(&head.noscript)),
            1,
        );
    } else {
        body_block.push_str(&format!(
            "<noscript>{}</noscript>\n",
            escape_html(&head.noscript)
        ));
    }
    if body_block.is_empty() {
        return doc;
    }
    match doc.rfind("</body>") {
        Some(at) => format!("{}{body_block}{}", &doc[..at], &doc[at..]),
        None => format!("{doc}{body_block}"),
    }
}

fn text_of<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// `1991–1999`, `since 1991`, `until 1999` or nothing.
fn years(begin: Option<i64>, end: Option<i64>) -> Option<String> {
    match (begin, end) {
        (Some(b), Some(e)) if b == e => Some(b.to_string()),
        (Some(b), Some(e)) => Some(format!("{b}\u{2013}{e}")),
        (Some(b), None) => Some(format!("since {b}")),
        (None, Some(e)) => Some(format!("until {e}")),
        (None, None) => None,
    }
}

/// The head of a band page from its `/bands/{id}` payload.
#[must_use]
pub fn band_head(band: &Value, origin: &str, bootstrap: String) -> Head {
    let name = text_of(band, "name").unwrap_or("Band");
    let id = text_of(band, "id").unwrap_or_default();
    let slug = text_of(band, "slug").unwrap_or("band");
    let canonical = format!("{origin}/band/{id}/{slug}");
    let assessment = band.get("assessment").filter(|a| a.is_object());
    let state = text_of(band, "analysis_state").unwrap_or("none");
    let tier = assessment
        .and_then(|a| a.get("tier"))
        .and_then(Value::as_i64)
        .and_then(|t| i16::try_from(t).ok());
    let flag = |key: &str| {
        assessment
            .and_then(|a| a.get(key))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };

    let mut qualifiers: Vec<String> = Vec::new();
    if let Some(country) = text_of(band, "country") {
        qualifiers.push(country.to_owned());
    }
    let begin = band.get("begin_year").and_then(Value::as_i64);
    let end = band.get("end_year").and_then(Value::as_i64);
    if let Some(y) = years(begin, end) {
        qualifiers.push(y);
    }
    let title = if qualifiers.is_empty() {
        format!("{name} \u{2014} evidence record | {SITE_NAME}")
    } else {
        format!(
            "{name} ({}) \u{2014} evidence record | {SITE_NAME}",
            qualifiers.join(", ")
        )
    };
    let description = match text_of(band, "disambiguation") {
        Some(d) => format!("Evidence record for {name}, {d}. {NEUTRAL_DESCRIPTION}"),
        None => format!("Evidence record for {name}. {NEUTRAL_DESCRIPTION}"),
    };
    // The meaning line is body text for readers without JavaScript; it is
    // not in the title or the Open Graph tags.
    let meaning = assessment
        .and_then(|a| text_of(a, "tier_meaning"))
        .or_else(|| text_of(band, "state_meaning"))
        .unwrap_or_default();
    let noscript = if meaning.is_empty() {
        format!("{name}. This page needs JavaScript to show the evidence.")
    } else {
        format!(
            "{name}. {}. This page needs JavaScript to show the evidence.",
            meaning.trim_end_matches('.')
        )
    };

    // Identity only: no rating, review or person types.
    let same_as: Vec<&str> = band
        .get("external_links")
        .and_then(Value::as_array)
        .map(|links| {
            links
                .iter()
                .filter(|l| matches!(text_of(l, "source"), Some("musicbrainz" | "wikidata")))
                .filter_map(|l| text_of(l, "url"))
                .collect()
        })
        .unwrap_or_default();
    let mut group = json!({"@context": "https://schema.org", "@type": "MusicGroup", "name": name, "url": canonical});
    if !same_as.is_empty() {
        group["sameAs"] = json!(same_as);
    }
    if let Some(country) = text_of(band, "country") {
        group["foundingLocation"] = json!({"@type": "Country", "name": country});
    }
    let crumbs = json!({
        "@context": "https://schema.org",
        "@type": "BreadcrumbList",
        "itemListElement": [
            {"@type": "ListItem", "position": 1, "name": SITE_NAME, "item": format!("{origin}/")},
            {"@type": "ListItem", "position": 2, "name": name, "item": canonical},
        ],
    });

    Head {
        title,
        description,
        robots: robots_for(state, tier, flag("reviewed"), flag("under_dispute")),
        og_title: format!("{name} \u{2014} evidence record"),
        canonical: Some(canonical),
        bootstrap: Some(bootstrap),
        json_ld: vec![group.to_string(), crumbs.to_string()],
        noscript,
    }
}

fn html_response(status: StatusCode, html: String, cache_control: &'static str) -> Response {
    let mut resp = Response::new(Body::from(html));
    *resp.status_mut() = status;
    let headers = resp.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(HTML));
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(cache_control),
    );
    resp
}

fn not_found_page(s: &PublicState) -> Response {
    let head = Head {
        title: format!("Not found | {SITE_NAME}"),
        description: "This page does not exist.".to_owned(),
        canonical: None,
        robots: "noindex",
        og_title: SITE_NAME.to_owned(),
        bootstrap: None,
        json_ld: Vec::new(),
        noscript: "This page does not exist.".to_owned(),
    };
    let mut resp = html_response(
        StatusCode::NOT_FOUND,
        render_shell(&s.shell, &head),
        "no-store",
    );
    resp.headers_mut().insert(
        header::HeaderName::from_static("x-robots-tag"),
        HeaderValue::from_static("noindex"),
    );
    resp
}

async fn shell_for(
    s: &PublicState,
    id_text: &str,
    given_slug: Option<&str>,
    client: &ClientInfo,
    headers: &HeaderMap,
) -> Response {
    let Ok(id) = Uuid::parse_str(id_text) else {
        return not_found_page(s);
    };
    let cached = match band_cached(s, id).await {
        Ok(BandOutcome::Moved(to)) => return permanent_redirect(&format!("/band/{to}")),
        Ok(BandOutcome::Body(cached)) => cached,
        Err(e) if e.status == StatusCode::NOT_FOUND => return not_found_page(s),
        Err(e) => return e.into_response(),
    };
    let Ok(band) = serde_json::from_slice::<Value>(&cached.body) else {
        return ApiError::internal("band payload is not JSON").into_response();
    };
    let slug = text_of(&band, "slug").unwrap_or("band");
    if given_slug != Some(slug) {
        return permanent_redirect(&format!("/band/{id}/{slug}"));
    }
    s.demand.page_view(id, client);
    let bootstrap = String::from_utf8_lossy(&cached.body).into_owned();
    let html = render_shell(&s.shell, &band_head(&band, &s.origin(), bootstrap));
    respond(headers, &Cached::new(html, HTML), BAND_CACHE_CONTROL)
}

/// `GET /band/{id}`: redirects to the canonical URL with the slug.
pub async fn band_shell_bare(
    State(s): State<PublicState>,
    Path(id): Path<String>,
    Extension(client): Extension<ClientInfo>,
    headers: HeaderMap,
) -> Response {
    shell_for(&s, &id, None, &client, &headers).await
}

/// `GET /band/{id}/{slug}`: the HTML shell of a band page. The ID is
/// authoritative; a wrong slug is a 308 to the right one.
pub async fn band_shell(
    State(s): State<PublicState>,
    Path((id, slug)): Path<(String, String)>,
    Extension(client): Extension<ClientInfo>,
    headers: HeaderMap,
) -> Response {
    shell_for(&s, &id, Some(&slug), &client, &headers).await
}

/// The text of `robots.txt`.
#[must_use]
pub fn robots_text(origin: &str) -> String {
    let mut out = String::from(
        "User-agent: *\nAllow: /band/\nAllow: /methodology\nDisallow: /api/\nDisallow: /search\n\
         Disallow: /dispute/\nDisallow: /tip/\nDisallow: /source/\n\n",
    );
    for agent in AI_CRAWLERS {
        out.push_str(&format!("User-agent: {agent}\n"));
    }
    out.push_str("Disallow: /\n\n");
    out.push_str(&format!("Sitemap: {origin}/sitemap.xml\n"));
    out
}

/// `GET /robots.txt`
pub async fn robots_txt(State(s): State<PublicState>, headers: HeaderMap) -> Response {
    respond(
        &headers,
        &Cached::new(robots_text(&s.origin()), TEXT),
        SITEMAP_CACHE_CONTROL,
    )
}

/// One sitemap entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SitemapUrl {
    /// Absolute URL.
    pub loc: String,
    /// RFC 3339 `lastmod`, when known.
    pub lastmod: Option<String>,
}

/// Number of sitemap documents for `urls` entries (at least one).
#[must_use]
pub fn sitemap_chunks(urls: usize) -> usize {
    urls.div_ceil(SITEMAP_CHUNK).max(1)
}

/// Parses `sitemap-{n}.xml` (n from 1, no leading zeros).
#[must_use]
pub fn parse_sitemap_file(file: &str) -> Option<usize> {
    let digits = file.strip_prefix("sitemap-")?.strip_suffix(".xml")?;
    if digits.is_empty()
        || digits.len() > 4
        || digits.starts_with('0')
        || !digits.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    digits.parse().ok()
}

/// The sitemap index document.
#[must_use]
pub fn sitemap_index_xml(origin: &str, chunks: usize) -> String {
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<sitemapindex xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n",
    );
    for n in 1..=chunks {
        out.push_str(&format!(
            "  <sitemap><loc>{}/sitemap-{n}.xml</loc></sitemap>\n",
            escape_html(origin)
        ));
    }
    out.push_str("</sitemapindex>\n");
    out
}

/// One `urlset` document.
#[must_use]
pub fn sitemap_urlset_xml(urls: &[SitemapUrl]) -> String {
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n",
    );
    for u in urls {
        out.push_str("  <url><loc>");
        out.push_str(&escape_html(&u.loc));
        out.push_str("</loc>");
        if let Some(lastmod) = &u.lastmod {
            out.push_str(&format!("<lastmod>{}</lastmod>", escape_html(lastmod)));
        }
        out.push_str("</url>\n");
    }
    out.push_str("</urlset>\n");
    out
}

/// Every URL of the sitemap: static pages, then indexable band pages by ID.
async fn sitemap_urls(s: &PublicState) -> ApiResult<Vec<SitemapUrl>> {
    let origin = s.origin();
    let mut urls: Vec<SitemapUrl> = STATIC_PAGES
        .iter()
        .map(|p| SitemapUrl {
            loc: format!("{origin}{p}"),
            lastmod: None,
        })
        .collect();
    let mut conn = bb_db::acquire(&s.app.public_pool).await?;
    let rows = repo::sitemap_rows(&mut conn, SITEMAP_MAX_ROWS).await?;
    drop(conn);
    urls.extend(rows.into_iter().map(|r| SitemapUrl {
        loc: format!(
            "{origin}/band/{}/{}",
            r.entity_id,
            bb_core::text::slugify(&r.canonical_name)
        ),
        lastmod: r.published_at.map(ts),
    }));
    Ok(urls)
}

/// `GET /sitemap.xml`: the sitemap index.
pub async fn sitemap_index(
    State(s): State<PublicState>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    if let Some(hit) = s.cache.get_sitemap("index").await {
        return Ok(respond(&headers, &hit, SITEMAP_CACHE_CONTROL));
    }
    let urls = sitemap_urls(&s).await?;
    let cached = Cached::new(
        sitemap_index_xml(&s.origin(), sitemap_chunks(urls.len())),
        XML,
    );
    s.cache
        .put_sitemap("index".to_owned(), cached.clone())
        .await;
    Ok(respond(&headers, &cached, SITEMAP_CACHE_CONTROL))
}

/// `GET /sitemap-{n}.xml`, routed as `/{file}`: any other single-segment
/// path is a 404.
pub async fn sitemap_chunk(
    State(s): State<PublicState>,
    Path(file): Path<String>,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let Some(n) = parse_sitemap_file(&file) else {
        return Err(ApiError::not_found("No such resource."));
    };
    QueryParams::parse(raw.as_deref(), &[])?;
    let key = format!("chunk-{n}");
    if let Some(hit) = s.cache.get_sitemap(&key).await {
        return Ok(respond(&headers, &hit, SITEMAP_CACHE_CONTROL));
    }
    let urls = sitemap_urls(&s).await?;
    if n > sitemap_chunks(urls.len()) {
        return Err(ApiError::not_found("No such sitemap."));
    }
    let start = (n - 1) * SITEMAP_CHUNK;
    let end = (start + SITEMAP_CHUNK).min(urls.len());
    let cached = Cached::new(sitemap_urlset_xml(urls.get(start..end).unwrap_or(&[])), XML);
    s.cache.put_sitemap(key, cached.clone()).await;
    Ok(respond(&headers, &cached, SITEMAP_CACHE_CONTROL))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn robots_table() {
        // (state, tier, reviewed, under_dispute, expected)
        let table = [
            ("published", Some(4), true, false, "index, follow"),
            ("published", Some(3), true, false, "index, follow"),
            ("published", Some(1), true, false, "index, follow"),
            ("published", Some(2), true, false, "index, follow"),
            ("published", Some(2), false, false, "noindex, follow"),
            ("published", Some(0), true, false, "noindex, follow"),
            ("published", Some(0), false, false, "noindex, follow"),
            ("none", None, false, false, "noindex, follow"),
            ("pending", None, false, false, "noindex, follow"),
            ("published", Some(4), true, true, "noindex, follow"),
            ("published", Some(3), false, false, "noindex, follow"),
            ("published", None, true, false, "noindex, follow"),
        ];
        for (state, tier, reviewed, dispute, want) in table {
            assert_eq!(
                robots_for(state, tier, reviewed, dispute),
                want,
                "{state} {tier:?} {reviewed} {dispute}"
            );
        }
    }

    #[test]
    fn bootstrap_is_escaped() {
        let raw = json!({"name": "</script><b>&\u{2028}"}).to_string();
        let escaped = escape_json_for_script(&raw);
        assert!(!escaped.contains('<') && !escaped.contains('>') && !escaped.contains('&'));
        assert!(!escaped.contains('\u{2028}'));
        let back: Value = serde_json::from_str(&escaped).unwrap();
        assert_eq!(back["name"], "</script><b>&\u{2028}");
    }

    fn band() -> Value {
        json!({
            "id": "01939f2e-0000-7000-8000-000000000001",
            "name": "Ex<ample> \"Band\"",
            "slug": "example-band",
            "disambiguation": "black metal from Oslo",
            "country": "NO",
            "begin_year": 1991,
            "end_year": null,
            "external_links": [
                {"source": "musicbrainz", "url": "https://musicbrainz.org/artist/x"},
                {"source": "bandcamp", "url": "https://example.bandcamp.com"},
            ],
            "analysis_state": "published",
            "state_meaning": null,
            "assessment": {"tier": 3, "tier_meaning": "Documented ties to the scene.", "reviewed": true, "under_dispute": false},
        })
    }

    #[test]
    fn band_shell_has_neutral_head() {
        let b = band();
        let head = band_head(&b, "https://example.org", b.to_string());
        assert_eq!(head.robots, "index, follow");
        assert_eq!(
            head.title,
            "Ex<ample> \"Band\" (NO, since 1991) \u{2014} evidence record | The Blacklist"
        );
        assert!(!head.title.contains("Documented") && !head.og_title.contains("Documented"));
        let html = render_shell(FALLBACK_SHELL, &head);
        assert_eq!(html.matches("<title>").count(), 1);
        assert!(html.contains("<title>Ex&lt;ample&gt; &quot;Band&quot; (NO, since 1991)"));
        assert!(html.contains(
            "<link rel=\"canonical\" href=\"https://example.org/band/01939f2e-0000-7000-8000-000000000001/example-band\">"
        ));
        assert!(html.contains("<meta name=\"robots\" content=\"index, follow\">"));
        assert!(html.contains("id=\"bb-bootstrap\">{"));
        assert!(html.contains(
            "<noscript>Ex&lt;ample&gt; &quot;Band&quot;. Documented ties to the scene. This page"
        ));
        assert!(html.contains("\"sameAs\":[\"https://musicbrainz.org/artist/x\"]"));
        assert!(!html.contains("Rating") && !html.contains("ClaimReview"));
        assert!(html.find("bb-bootstrap").unwrap() < html.find("</body>").unwrap());
        assert!(html.find("og:title").unwrap() < html.find("</head>").unwrap());
    }

    #[test]
    fn unpublished_bands_are_not_indexed() {
        let mut b = band();
        b["analysis_state"] = json!("pending");
        b["assessment"] = Value::Null;
        b["state_meaning"] = json!("An analysis is under way");
        let head = band_head(&b, "https://example.org", String::new());
        assert_eq!(head.robots, "noindex, follow");
        assert!(head.noscript.contains("An analysis is under way."));
    }

    #[test]
    fn sitemap_names_and_chunks() {
        assert_eq!(parse_sitemap_file("sitemap-1.xml"), Some(1));
        assert_eq!(parse_sitemap_file("sitemap-12.xml"), Some(12));
        for bad in [
            "sitemap-0.xml",
            "sitemap-01.xml",
            "sitemap-.xml",
            "sitemap-x.xml",
            "favicon.ico",
            "sitemap-1.xml.gz",
        ] {
            assert_eq!(parse_sitemap_file(bad), None, "{bad}");
        }
        assert_eq!(sitemap_chunks(0), 1);
        assert_eq!(sitemap_chunks(10_000), 1);
        assert_eq!(sitemap_chunks(10_001), 2);
        let xml = sitemap_urlset_xml(&[SitemapUrl {
            loc: "https://example.org/a?b&c".into(),
            lastmod: Some("2027-03-02T10:00:00Z".into()),
        }]);
        assert!(xml.contains(
            "<loc>https://example.org/a?b&amp;c</loc><lastmod>2027-03-02T10:00:00Z</lastmod>"
        ));
        assert!(sitemap_index_xml("https://example.org", 2)
            .contains("https://example.org/sitemap-2.xml"));
    }

    #[test]
    fn robots_txt_blocks_api_and_ai_crawlers() {
        let text = robots_text("https://example.org");
        assert!(text.contains("Disallow: /api/"));
        assert!(text.contains("User-agent: GPTBot\n"));
        assert!(text.ends_with("Sitemap: https://example.org/sitemap.xml\n"));
    }
}

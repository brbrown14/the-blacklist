//! Request and response helpers of the public handlers: strict query
//! strings, strict JSON bodies, path IDs, redirects and uncached JSON
//! (`abuse-protection.md`, "Input validation").

use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use serde::de::DeserializeOwned;
use serde_json::Value;
use time::{Date, OffsetDateTime};
use uuid::Uuid;

use crate::error::{ApiError, ApiResult, FieldError};

/// A parsed query string. Unknown parameters are a 400.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryParams {
    pairs: Vec<(String, String)>,
}

impl QueryParams {
    /// Parses a raw query string, allowing only the names in `allowed`.
    pub fn parse(raw: Option<&str>, allowed: &[&str]) -> ApiResult<Self> {
        let mut pairs = Vec::new();
        for (k, v) in url::form_urlencoded::parse(raw.unwrap_or_default().as_bytes()) {
            let name: &str = &k;
            if !allowed.contains(&name) {
                return Err(ApiError::bad_request(format!(
                    "Unknown query parameter: {}",
                    printable(name, 40)
                )));
            }
            if pairs.len() >= 64 {
                return Err(ApiError::bad_request("Too many query parameters."));
            }
            pairs.push((k.into_owned(), v.into_owned()));
        }
        Ok(Self { pairs })
    }

    /// A parameter that may appear at most once.
    pub fn one(&self, name: &str) -> ApiResult<Option<&str>> {
        let mut found: Option<&str> = None;
        for (k, v) in &self.pairs {
            if k == name {
                if found.is_some() {
                    return Err(ApiError::bad_request(format!(
                        "Query parameter {name} may be given only once."
                    )));
                }
                found = Some(v.as_str());
            }
        }
        Ok(found)
    }

    /// Every value of a repeatable parameter.
    #[must_use]
    pub fn all(&self, name: &str) -> Vec<&str> {
        self.pairs
            .iter()
            .filter(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
            .collect()
    }

    /// `limit`: absent → `default`; otherwise clamped to `1..=max`. A value
    /// that is not a number is a 400.
    pub fn limit(&self, default: usize, max: usize) -> ApiResult<usize> {
        match self.one("limit")? {
            None => Ok(default),
            Some(text) => text
                .trim()
                .parse::<i64>()
                .map(|n| usize::try_from(n.max(1)).unwrap_or(1).min(max))
                .map_err(|_| ApiError::bad_request("limit must be a number.")),
        }
    }
}

/// A user-supplied string made safe to echo in an error message.
#[must_use]
pub fn printable(s: &str, max_chars: usize) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .take(max_chars)
        .collect()
}

/// Parses a path ID. Anything that is not a UUID is a 404, not a 400, so
/// that the response is no oracle.
pub fn parse_id(text: &str) -> ApiResult<Uuid> {
    Uuid::parse_str(text.trim()).map_err(|_| ApiError::not_found("No such resource."))
}

/// A validation error on one field (422).
#[must_use]
pub fn field_error(field: &str, code: &str, message: impl Into<String>) -> ApiError {
    ApiError::validation(vec![FieldError::new(field, code, message)])
}

fn content_type_is_json(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|v| {
            v.split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase()
        })
        .is_some_and(|mime| {
            mime == "application/json"
                || (mime.starts_with("application/") && mime.ends_with("+json"))
        })
}

/// Reads a JSON request body: `Content-Type: application/json` or 415, at
/// most `max_bytes` or 413, well-formed JSON or 400, the expected shape with
/// no unknown fields or 422.
pub async fn read_json<T: DeserializeOwned>(
    headers: &HeaderMap,
    body: Body,
    max_bytes: usize,
) -> ApiResult<T> {
    if !content_type_is_json(headers) {
        return Err(ApiError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "validation",
            "Unsupported media type",
            "Send the body as application/json.",
        ));
    }
    let too_large = || {
        ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "validation",
            "Payload too large",
            format!("The request body may be at most {max_bytes} bytes."),
        )
    };
    let declared = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<usize>().ok());
    if declared.is_some_and(|n| n > max_bytes) {
        return Err(too_large());
    }
    let bytes = axum::body::to_bytes(body, max_bytes)
        .await
        .map_err(|_| too_large())?;
    parse_json(&bytes)
}

/// Parses a JSON body that was already read.
pub fn parse_json<T: DeserializeOwned>(bytes: &[u8]) -> ApiResult<T> {
    use serde_json::error::Category;
    serde_json::from_slice::<T>(bytes).map_err(|e| match e.classify() {
        Category::Data => field_error("body", "invalid_shape", printable(&e.to_string(), 200)),
        Category::Syntax | Category::Eof | Category::Io => {
            ApiError::bad_request("The request body is not valid JSON.")
        }
    })
}

/// An uncached JSON response (`Cache-Control: no-store`).
#[must_use]
pub fn no_store_json(status: StatusCode, value: &Value) -> Response {
    let mut resp = Response::new(Body::from(value.to_string()));
    *resp.status_mut() = status;
    let headers = resp.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(super::cache::JSON),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

/// A 308 to `location`.
#[must_use]
pub fn permanent_redirect(location: &str) -> Response {
    let mut resp = Response::new(Body::empty());
    *resp.status_mut() = StatusCode::PERMANENT_REDIRECT;
    match HeaderValue::from_str(location) {
        Ok(v) => {
            resp.headers_mut().insert(header::LOCATION, v);
        }
        Err(_) => *resp.status_mut() = StatusCode::NOT_FOUND,
    }
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=60"),
    );
    resp
}

/// A raw query string re-attached to a redirect target.
#[must_use]
pub fn with_query(path: &str, raw_query: Option<&str>) -> String {
    match raw_query.filter(|q| !q.is_empty()) {
        Some(q) => format!("{path}?{q}"),
        None => path.to_owned(),
    }
}

/// Percent-encodes one path segment (slugs may hold non-ASCII letters).
#[must_use]
#[allow(dead_code)] // not called by any handler yet
pub fn encode_segment(segment: &str) -> String {
    url::form_urlencoded::byte_serialize(segment.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}

/// RFC 3339 UTC timestamp for a response body.
#[must_use]
pub fn ts(t: OffsetDateTime) -> String {
    bb_core::time::rfc3339(t.to_offset(time::UtcOffset::UTC))
}

/// Optional timestamp as a JSON value.
#[must_use]
pub fn ts_opt(t: Option<OffsetDateTime>) -> Value {
    t.map_or(Value::Null, |t| Value::String(ts(t)))
}

/// `YYYY-MM-DD`.
#[must_use]
pub fn date(d: Date) -> String {
    format!("{:04}-{:02}-{:02}", d.year(), u8::from(d.month()), d.day())
}

/// Optional date as a JSON value.
#[must_use]
pub fn date_opt(d: Option<Date>) -> Value {
    d.map_or(Value::Null, |d| Value::String(date(d)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[test]
    fn unknown_parameters_are_rejected() {
        let q = QueryParams::parse(Some("q=abc&limit=5"), &["q", "limit"]).unwrap();
        assert_eq!(q.one("q").unwrap(), Some("abc"));
        assert_eq!(q.limit(20, 50).unwrap(), 5);
        let err = QueryParams::parse(Some("q=abc&debug=1"), &["q"]).unwrap_err();
        assert_eq!(err.status, StatusCode::BAD_REQUEST);
        assert!(QueryParams::parse(None, &[]).is_ok());
        assert!(QueryParams::parse(Some(""), &[]).is_ok());
    }

    #[test]
    fn repeatable_and_single_parameters() {
        let q = QueryParams::parse(
            Some("type=denial&type=conviction&polarity=refutes"),
            &["type", "polarity"],
        )
        .unwrap();
        assert_eq!(q.all("type"), vec!["denial", "conviction"]);
        assert!(q.one("type").is_err());
        assert_eq!(q.one("polarity").unwrap(), Some("refutes"));
        assert_eq!(q.one("cursor").unwrap(), None);
    }

    #[test]
    fn limit_is_clamped() {
        let parse = |s: &str| QueryParams::parse(Some(s), &["limit"]).unwrap();
        assert_eq!(parse("").limit(25, 50).unwrap(), 25);
        assert_eq!(parse("limit=0").limit(25, 50).unwrap(), 1);
        assert_eq!(parse("limit=-3").limit(25, 50).unwrap(), 1);
        assert_eq!(parse("limit=999").limit(25, 50).unwrap(), 50);
        assert!(parse("limit=ten").limit(25, 50).is_err());
    }

    #[test]
    fn decoding_of_percent_and_plus() {
        let q = QueryParams::parse(Some("q=mot%C3%B6rhead+live"), &["q"]).unwrap();
        assert_eq!(q.one("q").unwrap(), Some("motörhead live"));
    }

    #[test]
    fn path_ids_that_are_not_uuids_are_404() {
        assert_eq!(parse_id("nope").unwrap_err().status, StatusCode::NOT_FOUND);
        assert!(parse_id("01939f2e-0000-7000-8000-000000000000").is_ok());
    }

    #[derive(Debug, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body1 {
        #[allow(dead_code)]
        a: u32,
    }

    #[test]
    fn json_errors_by_category() {
        assert!(parse_json::<Body1>(b"{\"a\": 1}").is_ok());
        assert_eq!(
            parse_json::<Body1>(b"{\"a\": ").unwrap_err().status,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            parse_json::<Body1>(b"not json").unwrap_err().status,
            StatusCode::BAD_REQUEST
        );
        let unknown = parse_json::<Body1>(b"{\"a\": 1, \"b\": 2}").unwrap_err();
        assert_eq!(unknown.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            parse_json::<Body1>(b"{}").unwrap_err().status,
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }

    #[test]
    fn content_types() {
        let mut h = HeaderMap::new();
        assert!(!content_type_is_json(&h));
        h.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json; charset=utf-8"),
        );
        assert!(content_type_is_json(&h));
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"));
        assert!(!content_type_is_json(&h));
    }

    #[test]
    fn redirects_and_segments() {
        let r = permanent_redirect("/api/v1/bands/abc");
        assert_eq!(r.status(), StatusCode::PERMANENT_REDIRECT);
        assert_eq!(
            r.headers().get(header::LOCATION).unwrap(),
            "/api/v1/bands/abc"
        );
        assert_eq!(with_query("/a", Some("x=1")), "/a?x=1");
        assert_eq!(with_query("/a", None), "/a");
        assert_eq!(encode_segment("example-band"), "example-band");
        assert_eq!(encode_segment("мот"), "%D0%BC%D0%BE%D1%82");
    }

    #[test]
    fn dates_and_timestamps() {
        use time::macros::{date as d, datetime};
        assert_eq!(date(d!(2004 - 01 - 01)), "2004-01-01");
        assert_eq!(
            ts(datetime!(2027-03-02 10:15:00 UTC)),
            "2027-03-02T10:15:00Z"
        );
        assert_eq!(ts_opt(None), Value::Null);
    }
}

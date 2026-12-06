//! HTTP client for the offline teacher LLM (Qwen3-8B through llama.cpp's
//! OpenAI-compatible `/v1/chat/completions` with a JSON-schema grammar).
//!
//! Deviation from `tech-stack.md`: plain `reqwest` instead of `async-openai`.
//! The request is a single JSON body, and llama.cpp needs the non-standard
//! `chat_template_kwargs` field for the Qwen3 thinking switch, which is
//! simpler to send directly.
//!
//! The teacher is only reachable in GPU `teacher` mode; `teacher.*` jobs are
//! only leased in that mode, so a connection failure here is retryable.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{ChatMessage, ModelHttp, TeacherModel, TeacherOptions};
use crate::error::{Error, Result};
use crate::version::{sha256_hex, short_hash};

const SERVICE: &str = "teacher";

#[derive(Deserialize)]
struct ChatResponse {
    choices: Vec<Choice>,
}

#[derive(Deserialize)]
struct Choice {
    message: ChoiceMessage,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct ChoiceMessage {
    #[serde(default)]
    content: Option<String>,
}

/// The teacher over HTTP.
#[derive(Debug, Clone)]
pub struct HttpTeacher {
    http: ModelHttp,
    base_url: String,
    model: String,
    stamp: String,
}

impl HttpTeacher {
    /// A client for the server described by `[teacher]`.
    #[must_use]
    pub fn new(http: ModelHttp, base_url: &str, model: &str, sha256: &str) -> Self {
        Self {
            http,
            base_url: base_url.to_owned(),
            model: model.to_owned(),
            stamp: format!("{model}@{}", short_hash(sha256)),
        }
    }

    /// Whether the server answers `/health`.
    pub async fn healthy(&self) -> bool {
        self.http.healthy(&self.base_url).await
    }
}

/// Removes a leading `<think>…</think>` block and Markdown fences, in case
/// the server returns them despite the grammar.
fn strip_wrapping(content: &str) -> &str {
    let mut s = content.trim();
    if let Some(rest) = s.strip_prefix("<think>") {
        if let Some(end) = rest.find("</think>") {
            s = rest[end + "</think>".len()..].trim();
        }
    }
    if let Some(rest) = s.strip_prefix("```json") {
        s = rest.trim();
    } else if let Some(rest) = s.strip_prefix("```") {
        s = rest.trim();
    }
    s.strip_suffix("```").map_or(s, str::trim)
}

#[async_trait]
impl TeacherModel for HttpTeacher {
    fn model_stamp(&self) -> &str {
        &self.stamp
    }

    async fn complete_json(
        &self,
        messages: &[ChatMessage],
        schema: &Value,
        opts: &TeacherOptions,
    ) -> Result<Value> {
        let body = json!({
            "model": self.model,
            "messages": messages,
            "temperature": opts.temperature,
            "seed": opts.seed,
            "max_tokens": opts.max_tokens,
            "stream": false,
            "response_format": {
                "type": "json_schema",
                "json_schema": { "name": opts.schema_name, "strict": true, "schema": schema }
            },
            "chat_template_kwargs": { "enable_thinking": opts.thinking }
        });
        let resp: ChatResponse = self
            .http
            .post_json(SERVICE, &self.base_url, "/v1/chat/completions", &body)
            .await?;
        let choice = resp
            .choices
            .into_iter()
            .next()
            .ok_or_else(|| Error::upstream(SERVICE, "no choices in reply"))?;
        if choice.finish_reason.as_deref() == Some("length") {
            return Err(Error::upstream_fatal(
                SERVICE,
                "completion hit max_tokens before the JSON closed",
            ));
        }
        let content = choice.message.content.unwrap_or_default();
        serde_json::from_str(strip_wrapping(&content))
            .map_err(|e| Error::upstream_fatal(SERVICE, format!("reply is not JSON: {e}")))
    }
}

/// Key of one teacher request in a recording: SHA-256 over the messages, the
/// schema and the sampling options.
#[must_use]
pub fn request_key(messages: &[ChatMessage], schema: &Value, opts: &TeacherOptions) -> String {
    let canonical = json!({
        "messages": messages,
        "schema": schema,
        "temperature": opts.temperature,
        "seed": opts.seed,
        "thinking": opts.thinking,
        "schema_name": opts.schema_name,
    });
    sha256_hex(canonical.to_string().as_bytes())
}

/// A teacher that replays recorded replies (`[teacher] stub = true`, tests,
/// and the `eval` profile). Unknown requests get `fallback`, or a fatal error
/// when there is none.
#[derive(Debug)]
pub struct RecordedTeacher {
    stamp: String,
    replies: Mutex<BTreeMap<String, Value>>,
    fallback: Option<Value>,
}

impl RecordedTeacher {
    /// An empty recording that answers every request with `fallback`.
    #[must_use]
    pub fn new(stamp: impl Into<String>, fallback: Option<Value>) -> Self {
        Self {
            stamp: stamp.into(),
            replies: Mutex::new(BTreeMap::new()),
            fallback,
        }
    }

    /// Loads a recording: a JSON object of `request_key → reply`.
    pub fn from_file(
        stamp: impl Into<String>,
        path: &Path,
        fallback: Option<Value>,
    ) -> Result<Self> {
        let map: BTreeMap<String, Value> = serde_json::from_slice(&std::fs::read(path)?)?;
        Ok(Self {
            stamp: stamp.into(),
            replies: Mutex::new(map),
            fallback,
        })
    }

    /// Adds a reply.
    pub fn record(&self, key: impl Into<String>, reply: Value) {
        if let Ok(mut m) = self.replies.lock() {
            m.insert(key.into(), reply);
        }
    }
}

#[async_trait]
impl TeacherModel for RecordedTeacher {
    fn model_stamp(&self) -> &str {
        &self.stamp
    }

    async fn complete_json(
        &self,
        messages: &[ChatMessage],
        schema: &Value,
        opts: &TeacherOptions,
    ) -> Result<Value> {
        let key = request_key(messages, schema, opts);
        let hit = self.replies.lock().ok().and_then(|m| m.get(&key).cloned());
        hit.or_else(|| self.fallback.clone()).ok_or_else(|| {
            Error::upstream_fatal(
                SERVICE,
                format!("no recorded reply for request {}", short_hash(&key)),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapping_is_stripped() {
        assert_eq!(strip_wrapping("<think>hm</think>\n{\"a\":1}"), "{\"a\":1}");
        assert_eq!(strip_wrapping("```json\n{\"a\":1}\n```"), "{\"a\":1}");
        assert_eq!(strip_wrapping(" {\"a\":1} "), "{\"a\":1}");
    }

    #[tokio::test]
    async fn recorded_teacher_replays() {
        let opts = TeacherOptions {
            temperature: 0.0,
            seed: 1,
            max_tokens: 10,
            thinking: false,
            schema_name: "x".into(),
        };
        let msgs = [ChatMessage::user("hi")];
        let schema = json!({"type": "object"});
        let t = RecordedTeacher::new("stub@000000000000", None);
        assert!(t.complete_json(&msgs, &schema, &opts).await.is_err());
        t.record(request_key(&msgs, &schema, &opts), json!({"ok": true}));
        assert_eq!(
            t.complete_json(&msgs, &schema, &opts).await.unwrap(),
            json!({"ok": true})
        );
    }
}

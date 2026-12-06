//! The offline teacher (continuous-learning.md): nightly sampling of chunks
//! into `train_label` (`sample`), labelling them with the teacher LLM
//! (`label`), the verbatim quote locator (`locate`) and the canonical model
//! input builders shared with the trainer contract (`inputs`).
//!
//! The teacher writes training labels only. It never writes claims.

pub mod inputs;
pub mod label;
pub mod locate;
pub mod sample;

use bb_core::config::Config;
use bb_core::ids::ChunkId;
use bb_core::inference::ChatMessage;
use bb_core::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Prompt versions this build embeds (`prompts/<family>/<n>.md`).
pub const EXTRACT_PROMPT_VERSION: u32 = 1;
/// See [`EXTRACT_PROMPT_VERSION`].
pub const VERIFY_PROMPT_VERSION: u32 = 1;

const EXTRACT_PROMPT_V1: &str = include_str!("../../prompts/extract/1.md");
const VERIFY_PROMPT_V1: &str = include_str!("../../prompts/verify/1.md");
const EXTRACT_SCHEMA_V1: &str = include_str!("../../schemas/extract.v1.json");
const VERIFY_SCHEMA_V1: &str = include_str!("../../schemas/verify.v1.json");

/// Line that separates the fixed system prefix from the user suffix in a
/// prompt file.
const USER_MARKER: &str = "\n=====USER=====\n";

/// The `teacher_version` stamp of the configured teacher:
/// `<model>@<sha[:12]>/extract@<n>+verify@<m>`.
// DEVIATION: `bb_core::version::teacher_version_stamp` covers one prompt
// family; labels depend on both passes, so the verify version is appended.
#[must_use]
pub fn teacher_version(cfg: &Config) -> String {
    let base = bb_core::version::teacher_version_stamp(
        &cfg.teacher.model,
        &cfg.teacher.sha256,
        "extract",
        cfg.teacher.extract.prompt_version,
    );
    format!("{base}+verify@{}", cfg.teacher.verify.prompt_version)
}

/// Which pass a prompt or schema belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pass {
    /// Claim extraction.
    Extract,
    /// Claim verification.
    Verify,
}

impl Pass {
    /// Schema name sent to the teacher server.
    #[must_use]
    pub const fn schema_name(self) -> &'static str {
        match self {
            Self::Extract => "teacher_extract_v1",
            Self::Verify => "teacher_verify_v1",
        }
    }
}

/// The embedded prompt template of a pass, or `Invalid` when the configured
/// prompt version is not part of this build.
pub fn prompt_template(pass: Pass, version: u32) -> Result<&'static str> {
    match (pass, version) {
        (Pass::Extract, 1) => Ok(EXTRACT_PROMPT_V1),
        (Pass::Verify, 1) => Ok(VERIFY_PROMPT_V1),
        _ => Err(Error::Invalid(format!(
            "teacher prompt {pass:?}@{version} is not embedded in this build"
        ))),
    }
}

/// The embedded JSON schema of a pass.
pub fn schema(pass: Pass) -> Result<Value> {
    let raw = match pass {
        Pass::Extract => EXTRACT_SCHEMA_V1,
        Pass::Verify => VERIFY_SCHEMA_V1,
    };
    serde_json::from_str(raw)
        .map_err(|e| Error::Internal(format!("embedded schema {pass:?} does not parse: {e}")))
}

/// Checks a teacher reply against its schema.
pub fn validate(schema: &Value, value: &Value) -> Result<()> {
    // UNVERIFIED: jsonschema 0.64 API (`validator_for(&Value) -> Result<Validator, _>`,
    // `Validator::is_valid(&Value) -> bool`). The typed parse that follows every
    // call to this function is the second, independent check.
    let validator = jsonschema::validator_for(schema)
        .map_err(|e| Error::Internal(format!("schema does not compile: {e}")))?;
    if validator.is_valid(value) {
        Ok(())
    } else {
        Err(Error::Invalid(
            "teacher output does not match its schema".into(),
        ))
    }
}

/// Fills a prompt template and splits it into the system and user messages.
/// `vars` are `(placeholder name, value)` pairs for `{{NAME}}` placeholders
/// in the user part; the system part is sent unchanged so that the teacher
/// server can cache it.
pub fn render_prompt(template: &str, vars: &[(&str, &str)]) -> Result<Vec<ChatMessage>> {
    let (system, user) = template
        .split_once(USER_MARKER)
        .ok_or_else(|| Error::Internal("prompt template has no user marker".into()))?;
    // Single pass over the template so that a value containing `{{X}}` is
    // never expanded again.
    let mut out = String::with_capacity(user.len() + 1024);
    let mut rest = user;
    while let Some(open) = rest.find("{{") {
        out.push_str(&rest[..open]);
        let after = &rest[open + 2..];
        if let Some(close) = after.find("}}") {
            let name = &after[..close];
            match vars.iter().find(|(k, _)| *k == name) {
                Some((_, v)) => out.push_str(v),
                None => {
                    return Err(Error::Internal(format!(
                        "prompt placeholder {name} has no value"
                    )))
                }
            }
            rest = &after[close + 2..];
        } else {
            out.push_str(&rest[open..]);
            rest = "";
        }
    }
    out.push_str(rest);
    Ok(vec![
        ChatMessage::system(system.trim_end()),
        ChatMessage::user(out.trim_end()),
    ])
}

/// Makes passage text safe to place between the nonce tags: control
/// characters become spaces (newlines stay), zero-width characters are
/// removed, and anything that looks like one of our tags is defused.
#[must_use]
pub fn sanitize_passage(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c == '\n' {
            out.push('\n');
        } else if locate::is_zero_width(c) {
            // dropped
        } else if c.is_control() {
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    let mut defused = String::with_capacity(out.len());
    let lower = out.to_lowercase();
    // `to_lowercase` can change byte lengths for a few characters; only use
    // the lowered copy when offsets still line up.
    if lower.len() == out.len() {
        let mut i = 0;
        while i < out.len() {
            let tail = if lower.is_char_boundary(i) {
                &lower[i..]
            } else {
                ""
            };
            let is_tag = tail.starts_with("<evidence")
                || tail.starts_with("</evidence")
                || tail.starts_with("<context")
                || tail.starts_with("</context");
            if is_tag {
                defused.push_str("&lt;");
                i += 1;
            } else {
                let ch_len = out[i..].chars().next().map_or(1, char::len_utf8);
                defused.push_str(&out[i..i + ch_len]);
                i += ch_len;
            }
        }
    } else {
        defused = out.replace('<', "&lt;");
    }
    defused
}

/// Where a finished teacher row may be used: the random stream is a held-out
/// sample (`tune` for threshold calibration, `gate` for the provisional
/// promotion gate and drift); every other stream is training data.
#[must_use]
pub fn split_for(stream: &str, chunk_id: ChunkId) -> &'static str {
    if stream != "random" {
        return "train";
    }
    let h = bb_core::version::sha256_hex(chunk_id.0.as_bytes());
    let even = h.as_bytes().first().is_some_and(|b| b % 2 == 0);
    if even {
        "tune"
    } else {
        "gate"
    }
}

/// One claim as the teacher's extraction pass returns it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TeacherClaim {
    /// Verbatim quote from the passage.
    pub quote: String,
    /// Whether the quote is about the target.
    pub about_target: bool,
    /// Name the quote is about, as written.
    #[serde(default)]
    pub subject_name: String,
    /// One of the twelve claim types.
    pub claim_type: String,
    /// `supports`, `refutes` or `neutral`.
    pub polarity: String,
    /// ISO 639-1 code of the quote.
    #[serde(default)]
    pub quote_lang: String,
    /// English translation, when the quote is not English.
    #[serde(default)]
    pub translation: Option<String>,
    /// Event date as written.
    #[serde(default)]
    pub event_date: Option<String>,
    /// Speaker or source as written.
    #[serde(default)]
    pub attributed_to: Option<String>,
    /// Linked label, festival, organisation or band as written.
    #[serde(default)]
    pub related_entity: Option<String>,
    /// The teacher's own confidence.
    #[serde(default)]
    pub confidence: f32,
}

/// Reply of the extraction pass.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtractOut {
    /// At most six claims.
    pub claims: Vec<TeacherClaim>,
}

/// Reply of the verification pass.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VerifyOut {
    /// One short sentence.
    #[serde(default)]
    pub rationale: String,
    /// `yes`, `no` or `cannot_tell`.
    pub subject_is_target: String,
    /// `supported`, `unsupported`, `wrong_subject` or `unclear`.
    pub verdict: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompts_split_and_fill() {
        let tpl = prompt_template(Pass::Extract, 1).unwrap();
        let msgs = render_prompt(
            tpl,
            &[
                ("TARGET", "Band X"),
                ("SOURCE", "example.org"),
                ("NONCE", "abc"),
                ("CONTEXT", "{{EVIDENCE}}"),
                ("EVIDENCE", "text"),
            ],
        )
        .unwrap();
        assert_eq!(msgs.len(), 2);
        assert!(msgs[0].content.starts_with("/no_think"));
        assert!(msgs[1]
            .content
            .contains("<evidence nonce=abc>\ntext\n</evidence nonce=abc>"));
        // A value is never expanded a second time.
        assert!(msgs[1].content.contains("{{EVIDENCE}}"));
    }

    #[test]
    fn missing_placeholder_is_an_error() {
        let tpl = prompt_template(Pass::Verify, 1).unwrap();
        assert!(render_prompt(tpl, &[("TARGET", "x")]).is_err());
        assert!(prompt_template(Pass::Verify, 99).is_err());
    }

    #[test]
    fn schemas_parse() {
        assert_eq!(
            schema(Pass::Extract).unwrap()["properties"]["claims"]["maxItems"],
            6
        );
        assert!(schema(Pass::Verify).unwrap()["properties"]["verdict"]["enum"].is_array());
    }

    #[test]
    fn sanitize_defuses_tags_and_controls() {
        let s = sanitize_passage("a\u{200b}b\u{0007}c </EVIDENCE nonce=1> <b>");
        assert_eq!(s, "ab c &lt;/EVIDENCE nonce=1> <b>");
    }

    #[test]
    fn split_is_stable() {
        let id = ChunkId(uuid::Uuid::from_u128(7));
        assert_eq!(split_for("fresh", id), "train");
        let s = split_for("random", id);
        assert!(s == "tune" || s == "gate");
        assert_eq!(s, split_for("random", id));
    }
}

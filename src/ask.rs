//! AI Q&A backend for the Ask panel: one shared OpenAI-compatible
//! chat/completions client for the providers whose keys are already saved in
//! the Coding panel (providers.json). The supported platforms all speak the
//! same request/response shape, so only endpoint and model differ.
//!
//! Auth note: unlike GLM's quota monitor endpoint (raw key in Authorization),
//! the chat endpoint is the standard `Authorization: Bearer <key>` everywhere.
//!
//! Responses are consumed as an SSE stream (`stream: true`): every
//! `data: {"choices":[{"delta":…}]}` line is forwarded to a callback so the
//! panel can render the answer as it arrives. Reasoning models (Kimi K2, GLM
//! thinking) emit `reasoning_content` deltas before the answer; those are
//! surfaced separately so the panel can show the thinking process live.

use crate::storage;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// One conversation turn, OpenAI wire format.
#[derive(Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

impl ChatMessage {
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".into(),
            content: content.into(),
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: "assistant".into(),
            content: content.into(),
        }
    }
}

/// Endpoint + model per provider. `name` matches the `provider` field in
/// providers.json; models live here in one place so bumping one is a
/// one-line change.
pub struct ProviderSpec {
    pub name: &'static str,
    pub endpoint: &'static str,
    pub model: &'static str,
}

pub const PROVIDERS: &[ProviderSpec] = &[
    ProviderSpec {
        name: "GLM",
        // Coding-plan keys only work on the coding endpoint; the general
        // /api/paas/v4 endpoint ignores the subscription and bills the
        // platform wallet instead.
        endpoint: "https://open.bigmodel.cn/api/coding/paas/v4/chat/completions",
        model: "glm-5.3",
    },
    ProviderSpec {
        name: "DeepSeek",
        endpoint: "https://api.deepseek.com/chat/completions",
        model: "deepseek-chat",
    },
    ProviderSpec {
        name: "Kimi",
        // Coding-plan keys (sk-kimi-…) live on the new api.kimi.com platform
        // under the same /coding/v1 prefix as the usage endpoint; the old
        // api.moonshot.cn host rejects them.
        endpoint: "https://api.kimi.com/coding/v1/chat/completions",
        model: "kimi-k2-turbo-preview",
    },
];

pub fn spec(provider: &str) -> Option<&'static ProviderSpec> {
    PROVIDERS.iter().find(|s| s.name == provider)
}

/// First saved key for the provider (any monitor instance with a non-empty
/// key — the Ask panel does not distinguish between instances).
pub fn find_key(provider: &str) -> Option<String> {
    storage::load_monitors()
        .into_iter()
        .find(|m| m.provider == provider && !m.key.trim().is_empty())
        .map(|m| m.key)
}

pub enum AskError {
    /// 401/403 — the saved key is invalid or expired.
    Auth,
    Network(String),
    /// The server answered but not with a usable completion; carries the
    /// message shown to the user (HTTP status + API error body).
    Api(String),
}

impl std::fmt::Display for AskError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AskError::Auth => write!(f, "API key invalid or expired"),
            AskError::Network(e) => write!(f, "network error: {e}"),
            AskError::Api(e) => write!(f, "{e}"),
        }
    }
}

#[derive(Serialize)]
struct ChatRequest<'a> {
    model: &'a str,
    messages: &'a [ChatMessage],
    stream: bool,
}

// One SSE data line: {"choices":[{"delta":{"content":"…"}}]}. `choices` is
// absent/empty on trailing bookkeeping frames (e.g. GLM's final usage chunk).
#[derive(Default, Deserialize)]
struct ChatChunk {
    #[serde(default)]
    choices: Vec<ChunkChoice>,
}

#[derive(Default, Deserialize)]
struct ChunkChoice {
    #[serde(default)]
    delta: ChunkDelta,
}

#[derive(Default, Deserialize)]
struct ChunkDelta {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    reasoning_content: Option<String>,
}

// Error body shape shared by OpenAI-compatible servers:
// {"error": {"message": "..."}}.
#[derive(Deserialize)]
struct ApiErrorBody {
    #[serde(default)]
    error: Option<ApiError>,
}

#[derive(Deserialize)]
struct ApiError {
    #[serde(default)]
    message: String,
}

/// Which stream a delta belongs to: the answer text or the model's thinking
/// process (reasoning models only).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DeltaKind {
    Answer,
    Reasoning,
}

/// Streaming completion. Sends the whole history with `stream: true` and
/// forwards every delta to `on_delta` as it arrives. Returns `Ok(())` once
/// the stream completes with at least some answer/reasoning text; partial
/// text already delivered via the callback stays with the caller on error.
pub async fn complete_stream(
    provider: &str,
    api_key: &str,
    history: &[ChatMessage],
    mut on_delta: impl FnMut(DeltaKind, &str),
) -> Result<(), AskError> {
    let spec = spec(provider)
        .ok_or_else(|| AskError::Api(format!("unsupported provider '{provider}'")))?;
    // No whole-request timeout: it would cut long generations mid-stream.
    // Instead: fast-fail on connect, and a per-read stall timeout in the
    // receive loop below.
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| AskError::Network(e.to_string()))?;
    let body = ChatRequest {
        model: spec.model,
        messages: history,
        stream: true,
    };
    let mut resp = client
        .post(spec.endpoint)
        .bearer_auth(api_key)
        .header("Accept", "text/event-stream")
        .json(&body)
        .send()
        .await
        .map_err(|e| AskError::Network(e.to_string()))?;
    let status = resp.status();
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Err(AskError::Auth);
    }
    if !status.is_success() {
        let text = resp
            .text()
            .await
            .map_err(|e| AskError::Network(e.to_string()))?;
        let detail = serde_json::from_str::<ApiErrorBody>(&text)
            .ok()
            .and_then(|b| b.error)
            .map(|e| e.message)
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| truncate(&text, 160));
        return Err(AskError::Api(format!("HTTP {status}: {detail}")));
    }

    let mut received = false;
    {
        let mut forward = |kind: DeltaKind, chunk: &str| {
            received = true;
            on_delta(kind, chunk);
        };
        let mut buf: Vec<u8> = Vec::new();
        loop {
            // Per-read timeout: the SSE stream always has data in flight while
            // the model is generating (answer or reasoning deltas), so a long
            // silent gap means the stream is dead.
            let chunk = tokio::time::timeout(Duration::from_secs(90), resp.chunk())
                .await
                .map_err(|_| AskError::Network("stream stalled for 90s".into()))?
                .map_err(|e| AskError::Network(e.to_string()))?;
            let Some(bytes) = chunk else { break };
            if feed_sse_bytes(&mut buf, &bytes, &mut forward) {
                break;
            }
        }
        // A final line without a trailing newline (stream ended right after
        // it) is still valid SSE and must not be dropped.
        if !buf.is_empty() {
            let line = String::from_utf8_lossy(&buf).into_owned();
            buf.clear();
            sse_line(&line, &mut forward);
        }
    }
    if !received {
        return Err(AskError::Api("response contained no answer".into()));
    }
    Ok(())
}

/// Appends raw stream bytes to the line buffer and dispatches every complete
/// line. Returns true when the stream's `[DONE]` sentinel was seen.
fn feed_sse_bytes(
    buf: &mut Vec<u8>,
    bytes: &[u8],
    on_delta: &mut impl FnMut(DeltaKind, &str),
) -> bool {
    buf.extend_from_slice(bytes);
    // Lines are split on the byte `\n`, so multi-byte UTF-8 characters can
    // never be cut in half by a chunk boundary *within* a line — only between
    // buffer refills, which this loop handles.
    while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
        let mut line: Vec<u8> = buf.drain(..=pos).collect();
        line.pop();
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        let line = String::from_utf8_lossy(&line).into_owned();
        if sse_line(&line, on_delta) {
            return true;
        }
    }
    false
}

/// Parses one SSE line (no trailing newline). Returns true on `[DONE]`.
fn sse_line(line: &str, on_delta: &mut impl FnMut(DeltaKind, &str)) -> bool {
    // Blank lines dispatch events (nothing to do — we work line-wise) and
    // `:`-prefixed lines are keep-alive comments.
    let Some(data) = line.strip_prefix("data:") else {
        return false;
    };
    let data = data.strip_prefix(' ').unwrap_or(data);
    if data.trim() == "[DONE]" {
        return true;
    }
    let Ok(chunk) = serde_json::from_str::<ChatChunk>(data) else {
        return false;
    };
    if let Some(choice) = chunk.choices.into_iter().next() {
        if let Some(c) = choice.delta.content {
            if !c.is_empty() {
                on_delta(DeltaKind::Answer, &c);
            }
        }
        if let Some(r) = choice.delta.reasoning_content {
            if !r.is_empty() {
                on_delta(DeltaKind::Reasoning, &r);
            }
        }
    }
    false
}

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_answer_and_reasoning_deltas() {
        let mut out: Vec<(DeltaKind, String)> = Vec::new();
        let mut cb = |k: DeltaKind, s: &str| out.push((k, s.to_string()));
        let json = r#"{"choices":[{"delta":{"content":"你好","reasoning_content":"思考"}}]}"#;
        let chunk: ChatChunk = serde_json::from_str(json).unwrap();
        if let Some(choice) = chunk.choices.into_iter().next() {
            if let Some(c) = choice.delta.content {
                cb(DeltaKind::Answer, &c);
            }
            if let Some(r) = choice.delta.reasoning_content {
                cb(DeltaKind::Reasoning, &r);
            }
        }
        assert_eq!(
            out,
            vec![
                (DeltaKind::Answer, "你好".into()),
                (DeltaKind::Reasoning, "思考".into())
            ]
        );
    }

    #[test]
    fn missing_fields_and_empty_choices_parse() {
        let chunk: ChatChunk = serde_json::from_str(r#"{"choices":[{"delta":{"content":null}}]}"#)
            .unwrap();
        assert!(chunk.choices[0].delta.content.is_none());
        let empty: ChatChunk = serde_json::from_str("{}").unwrap();
        assert!(empty.choices.is_empty());
        // GLM's trailing usage frame carries no choices — must parse and skip.
        let usage: ChatChunk = serde_json::from_str(r#"{"id":"x","usage":{"total_tokens":9}}"#).unwrap();
        assert!(usage.choices.is_empty());
    }

    #[test]
    fn sse_line_handles_done_comments_and_garbage() {
        let mut cb = |_: DeltaKind, _: &str| {};
        assert!(sse_line("data: [DONE]", &mut cb));
        assert!(sse_line("data:[DONE]", &mut cb));
        assert!(!sse_line("", &mut cb));
        assert!(!sse_line(": keep-alive", &mut cb));
        assert!(!sse_line("event: message", &mut cb));
        assert!(!sse_line("data: not json", &mut cb));
    }

    #[test]
    fn sse_line_dispatches_content() {
        let mut got: Vec<(&str, String)> = Vec::new();
        let mut cb = |k: DeltaKind, s: &str| {
            let name = match k {
                DeltaKind::Answer => "a",
                DeltaKind::Reasoning => "r",
            };
            got.push((name, s.to_string()));
        };
        assert!(!sse_line(
            r#"data: {"choices":[{"delta":{"content":"hi"}}]}"#,
            &mut cb
        ));
        assert_eq!(got, vec![("a", "hi".into())]);
    }

    #[test]
    fn feed_sse_reassembles_lines_across_chunk_boundaries() {
        let mut got = String::new();
        let mut buf = Vec::new();
        // One JSON frame split into three network chunks, each cutting inside
        // a multi-byte character.
        let frame = format!(
            "data: {{\"choices\":[{{\"delta\":{{\"content\":\"{}\"}}}}]}}\n",
            "中文字符"
        );
        let bytes = frame.as_bytes();
        let (a, rest) = bytes.split_at(bytes.len() / 3);
        let (b, c) = rest.split_at(rest.len() / 2);
        {
            let mut cb = |_: DeltaKind, s: &str| got.push_str(s);
            assert!(!feed_sse_bytes(&mut buf, a, &mut cb));
            assert!(!feed_sse_bytes(&mut buf, b, &mut cb));
            assert!(!feed_sse_bytes(&mut buf, c, &mut cb));

            // [DONE] split across chunks still terminates.
            assert!(!feed_sse_bytes(&mut buf, b"data: [DO", &mut cb));
            assert!(feed_sse_bytes(&mut buf, b"NE]\n", &mut cb));
        }
        assert_eq!(got, "中文字符");
        assert!(buf.is_empty());
    }

    #[test]
    fn extracts_api_error_message() {
        let body = r#"{"error":{"message":"Model not exists","code":"1002"}}"#;
        let parsed: ApiErrorBody = serde_json::from_str(body).unwrap();
        assert_eq!(parsed.error.unwrap().message, "Model not exists");
    }

    #[test]
    fn request_body_shape() {
        let history = vec![ChatMessage::user("hi"), ChatMessage::assistant("hello")];
        let body = ChatRequest {
            model: "m",
            messages: &history,
            stream: true,
        };
        let json = serde_json::to_value(&body).unwrap();
        assert_eq!(json["model"], "m");
        assert_eq!(json["stream"], true);
        assert_eq!(json["messages"][0]["role"], "user");
        assert_eq!(json["messages"][1]["content"], "hello");
    }

    #[test]
    fn specs_cover_well_known_providers() {
        assert_eq!(spec("GLM").unwrap().model, "glm-5.3");
        assert!(spec("GLM").unwrap().endpoint.contains("/api/coding/paas/v4"));
        assert!(spec("DeepSeek").unwrap().endpoint.contains("api.deepseek.com"));
        assert!(spec("Kimi").is_some());
        assert!(spec("Nope").is_none());
    }

    #[test]
    fn truncate_stays_on_char_boundary() {
        assert_eq!(truncate("abc", 5), "abc");
        assert!(truncate("héllo wörld", 5).ends_with('…'));
    }
}

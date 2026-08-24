//! AI Q&A backend for the Ask panel: one shared OpenAI-compatible
//! chat/completions client for the providers whose keys are already saved in
//! the Coding panel (providers.json). The supported platforms all speak the
//! same request/response shape, so only endpoint and model differ.
//!
//! Auth note: unlike GLM's quota monitor endpoint (raw key in Authorization),
//! the chat endpoint is the standard `Authorization: Bearer <key>` everywhere.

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
        endpoint: "https://open.bigmodel.cn/api/paas/v4/chat/completions",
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

#[derive(Deserialize)]
struct ChatResponse {
    #[serde(default)]
    choices: Vec<Choice>,
}

#[derive(Deserialize)]
struct Choice {
    #[serde(default)]
    message: RespMessage,
}

#[derive(Default, Deserialize)]
struct RespMessage {
    // Some servers return `"content": null` for empty turns.
    #[serde(default)]
    content: Option<String>,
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

/// One-shot completion: sends the whole history and waits for the full
/// answer (no streaming — the panel shows typing dots while this runs).
pub async fn complete(
    provider: &str,
    api_key: &str,
    history: &[ChatMessage],
) -> Result<String, AskError> {
    let spec = spec(provider)
        .ok_or_else(|| AskError::Api(format!("unsupported provider '{provider}'")))?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|e| AskError::Network(e.to_string()))?;
    let body = ChatRequest {
        model: spec.model,
        messages: history,
        stream: false,
    };
    let resp = client
        .post(spec.endpoint)
        .bearer_auth(api_key)
        .header("Accept", "application/json")
        .json(&body)
        .send()
        .await
        .map_err(|e| AskError::Network(e.to_string()))?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| AskError::Network(e.to_string()))?;
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Err(AskError::Auth);
    }
    if !status.is_success() {
        let detail = serde_json::from_str::<ApiErrorBody>(&text)
            .ok()
            .and_then(|b| b.error)
            .map(|e| e.message)
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| truncate(&text, 160));
        return Err(AskError::Api(format!("HTTP {status}: {detail}")));
    }
    let parsed: ChatResponse =
        serde_json::from_str(&text).map_err(|e| AskError::Api(format!("unexpected response: {e}")))?;
    parsed
        .choices
        .into_iter()
        .next()
        .and_then(|c| c.message.content)
        .ok_or_else(|| AskError::Api("response contained no answer".into()))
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
    fn parses_answer_from_openai_shape() {
        let parsed: ChatResponse =
            serde_json::from_str(r#"{"choices":[{"message":{"role":"assistant","content":"hello there"}}]}"#)
                .unwrap();
        let answer = parsed
            .choices
            .into_iter()
            .next()
            .unwrap()
            .message
            .content
            .unwrap();
        assert_eq!(answer, "hello there");
    }

    #[test]
    fn null_content_and_missing_choices_parse() {
        let parsed: ChatResponse =
            serde_json::from_str(r#"{"choices":[{"message":{"content":null}}]}"#).unwrap();
        assert!(parsed.choices[0].message.content.is_none());
        let empty: ChatResponse = serde_json::from_str("{}").unwrap();
        assert!(empty.choices.is_empty());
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
            stream: false,
        };
        let json = serde_json::to_value(&body).unwrap();
        assert_eq!(json["model"], "m");
        assert_eq!(json["stream"], false);
        assert_eq!(json["messages"][0]["role"], "user");
        assert_eq!(json["messages"][1]["content"], "hello");
    }

    #[test]
    fn specs_cover_well_known_providers() {
        assert_eq!(spec("GLM").unwrap().model, "glm-5.3");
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

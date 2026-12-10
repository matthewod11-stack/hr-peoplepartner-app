// People Partner - OpenAI Provider
// Implements the Provider trait for the OpenAI Chat Completions API

use reqwest::Client;
use serde::{Deserialize, Serialize};

use crate::models::ModelInfo;
use crate::provider::{Provider, ProviderConfig, ProviderMessage, ProviderResponse, StreamDelta};

// ============================================================================
// Constants
// ============================================================================

const OPENAI_API_URL: &str = "https://api.openai.com/v1/chat/completions";
const MODEL: &str = "gpt-6.2-sol";
const MAX_TOKENS: u32 = 16_000;

// ============================================================================
// OpenAI Wire Types (Request)
// ============================================================================

#[derive(Debug, Serialize)]
struct ChatCompletionRequest {
    model: String,
    /// Covers visible output plus reasoning tokens. `max_tokens` is
    /// deprecated and rejected by reasoning models.
    max_completion_tokens: u32,
    messages: Vec<OpenAIMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct OpenAIMessage {
    role: String,
    content: String,
}

// ============================================================================
// OpenAI Wire Types (Response)
// ============================================================================

#[derive(Debug, Deserialize)]
struct ChatCompletionResponse {
    #[allow(dead_code)]
    id: String,
    choices: Vec<Choice>,
    #[allow(dead_code)]
    model: String,
    usage: Usage,
}

#[derive(Debug, Deserialize)]
struct Choice {
    #[allow(dead_code)]
    index: u32,
    message: ChoiceMessage,
    finish_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ChoiceMessage {
    #[allow(dead_code)]
    role: String,
    content: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Usage {
    prompt_tokens: u32,
    completion_tokens: u32,
    #[allow(dead_code)]
    total_tokens: u32,
}

// ============================================================================
// OpenAI Wire Types (Error)
// ============================================================================

#[derive(Debug, Deserialize)]
struct ApiErrorResponse {
    error: ApiErrorDetail,
}

#[derive(Debug, Deserialize)]
struct ApiErrorDetail {
    message: String,
    #[serde(rename = "type")]
    error_type: String,
    #[allow(dead_code)]
    code: Option<String>,
}

// ============================================================================
// OpenAI SSE Types
// ============================================================================

#[derive(Debug, Deserialize)]
struct StreamChunkResponse {
    #[allow(dead_code)]
    id: String,
    choices: Vec<StreamChoice>,
}

#[derive(Debug, Deserialize)]
struct StreamChoice {
    #[allow(dead_code)]
    index: u32,
    delta: StreamDeltaContent,
    finish_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct StreamDeltaContent {
    #[serde(default)]
    content: Option<String>,
}

// ============================================================================
// OpenAIProvider
// ============================================================================

pub struct OpenAIProvider {
    config: ProviderConfig,
}

impl OpenAIProvider {
    pub fn new() -> Self {
        Self {
            config: ProviderConfig {
                model: MODEL.to_string(),
                max_tokens: MAX_TOKENS,
                api_url: OPENAI_API_URL.to_string(),
                supports_temperature: false,
            },
        }
    }

    pub fn new_with_model(info: &ModelInfo) -> Self {
        Self {
            config: ProviderConfig {
                model: info.id.clone(),
                max_tokens: info.max_output_tokens,
                api_url: OPENAI_API_URL.to_string(),
                supports_temperature: info.supports_temperature,
            },
        }
    }

    /// Build a ChatCompletionRequest body.
    /// System prompt is prepended as messages[0] with role "system".
    fn build_chat_request(
        &self,
        messages: &[ProviderMessage],
        system_prompt: &Option<String>,
        stream: bool,
        temperature: Option<f32>,
    ) -> ChatCompletionRequest {
        let mut openai_messages: Vec<OpenAIMessage> = Vec::new();

        // Prepend system prompt as first message
        if let Some(system) = system_prompt {
            openai_messages.push(OpenAIMessage {
                role: "system".to_string(),
                content: system.clone(),
            });
        }

        // Convert ProviderMessages to OpenAIMessages
        for m in messages {
            openai_messages.push(OpenAIMessage {
                role: m.role.clone(),
                content: m.content.clone(),
            });
        }

        ChatCompletionRequest {
            model: self.config.model.clone(),
            max_completion_tokens: self.config.max_tokens,
            messages: openai_messages,
            stream: if stream { Some(true) } else { None },
            temperature: temperature.filter(|_| self.config.supports_temperature),
        }
    }
}

impl Provider for OpenAIProvider {
    fn id(&self) -> &str {
        "openai"
    }

    fn display_name(&self) -> &str {
        "OpenAI"
    }

    fn config(&self) -> &ProviderConfig {
        &self.config
    }

    fn validate_key_format(&self, key: &str) -> bool {
        key.starts_with("sk-") && key.len() > 20
    }

    fn key_prefix_hint(&self) -> &str {
        "sk-..."
    }

    fn build_request(
        &self,
        client: &Client,
        messages: &[ProviderMessage],
        system_prompt: &Option<String>,
        api_key: &str,
        temperature: Option<f32>,
    ) -> reqwest::RequestBuilder {
        let body = self.build_chat_request(messages, system_prompt, false, temperature);
        client
            .post(&self.config.api_url)
            .header("Authorization", format!("Bearer {}", api_key))
            .header("content-type", "application/json")
            .json(&body)
    }

    fn build_streaming_request(
        &self,
        client: &Client,
        messages: &[ProviderMessage],
        system_prompt: &Option<String>,
        api_key: &str,
    ) -> reqwest::RequestBuilder {
        let body = self.build_chat_request(messages, system_prompt, true, None);
        client
            .post(&self.config.api_url)
            .header("Authorization", format!("Bearer {}", api_key))
            .header("content-type", "application/json")
            .json(&body)
    }

    fn parse_response(&self, body: &str) -> Result<ProviderResponse, String> {
        let response: ChatCompletionResponse =
            serde_json::from_str(body).map_err(|e| format!("Failed to parse response: {}", e))?;

        let content = response
            .choices
            .first()
            .and_then(|c| c.message.content.clone())
            .unwrap_or_default();

        // Reasoning counts against the token cap, so a reply can be cut off
        // before any visible text. Report that instead of a blank success.
        let cut_off = response
            .choices
            .first()
            .and_then(|c| c.finish_reason.as_deref())
            == Some("length");
        if cut_off && content.trim().is_empty() {
            return Err(
                "The model ran out of output budget before writing an answer. Please try again or shorten the question."
                    .to_string(),
            );
        }

        Ok(ProviderResponse {
            content,
            input_tokens: response.usage.prompt_tokens,
            output_tokens: response.usage.completion_tokens,
        })
    }

    fn parse_sse_event(&self, data: &str) -> Option<StreamDelta> {
        // [DONE] is not valid JSON — check before parsing
        if data.trim() == "[DONE]" {
            return Some(StreamDelta::Done);
        }

        let chunk: StreamChunkResponse = serde_json::from_str(data).ok()?;
        let choice = chunk.choices.first()?;

        // finish_reason: "stop" → ignore (avoid double-Done with [DONE])
        if choice.finish_reason.as_deref() == Some("stop") {
            return None;
        }

        // Text content delta
        if let Some(ref text) = choice.delta.content {
            return Some(StreamDelta::TextDelta(text.clone()));
        }

        // Empty delta (e.g. role-only chunk at start) → ignore
        None
    }

    fn parse_error_response(&self, body: &str) -> String {
        if let Ok(api_error) = serde_json::from_str::<ApiErrorResponse>(body) {
            format!("{}: {}", api_error.error.error_type, api_error.error.message)
        } else {
            body.to_string()
        }
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_openai_provider_id() {
        let provider = OpenAIProvider::new();
        assert_eq!(provider.id(), "openai");
    }

    #[test]
    fn test_openai_provider_display_name() {
        let provider = OpenAIProvider::new();
        assert_eq!(provider.display_name(), "OpenAI");
    }

    #[test]
    fn test_openai_provider_config() {
        let provider = OpenAIProvider::new();
        let config = provider.config();
        assert_eq!(config.model, "gpt-6.2-sol");
        assert_eq!(config.max_tokens, 16_000);
        assert_eq!(config.api_url, "https://api.openai.com/v1/chat/completions");
    }

    #[test]
    fn test_validate_key_format_valid() {
        let provider = OpenAIProvider::new();
        assert!(provider.validate_key_format("sk-proj-abcdefghijklmnopqrst"));
        assert!(provider.validate_key_format("sk-abcdefghijklmnopqrstuvwxyz"));
    }

    #[test]
    fn test_validate_key_format_invalid() {
        let provider = OpenAIProvider::new();
        assert!(!provider.validate_key_format(""));
        assert!(!provider.validate_key_format("sk-short"));
        assert!(!provider.validate_key_format("openai-key-12345678901234567890"));
        assert!(!provider.validate_key_format("pk-abcdefghijklmnopqrstuvwxyz"));
    }

    #[test]
    fn test_parse_response_success() {
        let provider = OpenAIProvider::new();
        let json = r#"{
            "id": "chatcmpl-123",
            "choices": [{
                "index": 0,
                "message": {"role": "assistant", "content": "Hello, how can I help?"},
                "finish_reason": "stop"
            }],
            "model": "gpt-4o",
            "usage": {"prompt_tokens": 10, "completion_tokens": 8, "total_tokens": 18}
        }"#;

        let result = provider.parse_response(json).unwrap();
        assert_eq!(result.content, "Hello, how can I help?");
        assert_eq!(result.input_tokens, 10);
        assert_eq!(result.output_tokens, 8);
    }

    #[test]
    fn test_parse_response_error() {
        let provider = OpenAIProvider::new();
        let result = provider.parse_response("not valid json");
        assert!(result.is_err());
    }

    #[test]
    fn test_parse_response_null_content() {
        let provider = OpenAIProvider::new();
        let json = r#"{
            "id": "chatcmpl-456",
            "choices": [{
                "index": 0,
                "message": {"role": "assistant", "content": null},
                "finish_reason": "stop"
            }],
            "model": "gpt-4o",
            "usage": {"prompt_tokens": 5, "completion_tokens": 0, "total_tokens": 5}
        }"#;

        let result = provider.parse_response(json).unwrap();
        assert_eq!(result.content, "");
    }

    #[test]
    fn test_parse_sse_text_delta() {
        let provider = OpenAIProvider::new();
        let data = r#"{"id":"chatcmpl-123","choices":[{"index":0,"delta":{"content":"Hello"},"finish_reason":null}]}"#;

        let delta = provider.parse_sse_event(data).unwrap();
        match delta {
            StreamDelta::TextDelta(text) => assert_eq!(text, "Hello"),
            other => panic!("Expected TextDelta, got {:?}", other),
        }
    }

    #[test]
    fn test_parse_sse_done() {
        let provider = OpenAIProvider::new();
        let delta = provider.parse_sse_event("[DONE]").unwrap();
        match delta {
            StreamDelta::Done => {}
            other => panic!("Expected Done, got {:?}", other),
        }
    }

    #[test]
    fn test_parse_sse_finish_reason_stop() {
        let provider = OpenAIProvider::new();
        let data = r#"{"id":"chatcmpl-123","choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}"#;

        let result = provider.parse_sse_event(data);
        assert!(result.is_none(), "finish_reason=stop should return None to avoid double-Done");
    }

    #[test]
    fn test_parse_sse_empty_delta() {
        let provider = OpenAIProvider::new();
        let data = r#"{"id":"chatcmpl-123","choices":[{"index":0,"delta":{},"finish_reason":null}]}"#;

        let result = provider.parse_sse_event(data);
        assert!(result.is_none());
    }

    #[test]
    fn test_parse_sse_invalid_json() {
        let provider = OpenAIProvider::new();
        let result = provider.parse_sse_event("not json at all");
        assert!(result.is_none());
    }

    #[test]
    fn test_parse_error_response_structured() {
        let provider = OpenAIProvider::new();
        let json = r#"{"error": {"message": "Invalid API key", "type": "invalid_request_error", "code": "invalid_api_key"}}"#;

        let result = provider.parse_error_response(json);
        assert_eq!(result, "invalid_request_error: Invalid API key");
    }

    #[test]
    fn test_parse_error_response_fallback() {
        let provider = OpenAIProvider::new();
        let raw = "Some unexpected error text";

        let result = provider.parse_error_response(raw);
        assert_eq!(result, "Some unexpected error text");
    }

    #[test]
    fn test_build_chat_request() {
        let provider = OpenAIProvider::new();
        let messages = vec![
            ProviderMessage {
                role: "user".to_string(),
                content: "Hello".to_string(),
            },
        ];
        let system = Some("You are helpful.".to_string());

        let req = provider.build_chat_request(&messages, &system, true, None);
        assert_eq!(req.model, "gpt-6.2-sol");
        assert_eq!(req.max_completion_tokens, 16_000);
        // System prompt becomes messages[0]
        assert_eq!(req.messages.len(), 2);
        assert_eq!(req.messages[0].role, "system");
        assert_eq!(req.messages[0].content, "You are helpful.");
        assert_eq!(req.messages[1].role, "user");
        assert_eq!(req.messages[1].content, "Hello");
        assert_eq!(req.stream, Some(true));
    }

    #[test]
    fn test_parse_response_cut_off_during_reasoning_is_an_error() {
        let provider = OpenAIProvider::new();
        let body = r#"{
            "id": "chatcmpl-1",
            "model": "gpt-6.2-sol",
            "choices": [{"index": 0, "message": {"role": "assistant", "content": ""}, "finish_reason": "length"}],
            "usage": {"prompt_tokens": 10, "completion_tokens": 16000, "total_tokens": 16010}
        }"#;
        let err = provider.parse_response(body).unwrap_err();
        assert!(err.contains("ran out of output budget"), "got: {err}");
    }

    #[test]
    fn test_parse_response_truncated_with_text_is_kept() {
        let provider = OpenAIProvider::new();
        let body = r#"{
            "id": "chatcmpl-1",
            "model": "gpt-6.2-sol",
            "choices": [{"index": 0, "message": {"role": "assistant", "content": "Partial"}, "finish_reason": "length"}],
            "usage": {"prompt_tokens": 10, "completion_tokens": 16000, "total_tokens": 16010}
        }"#;
        assert_eq!(provider.parse_response(body).unwrap().content, "Partial");
    }

    fn temperature_test_model(supports_temperature: bool) -> ModelInfo {
        ModelInfo {
            id: "test-model".into(),
            display_name: "Test".into(),
            context_window: 200_000,
            max_output_tokens: 16_000,
            tier: crate::models::ModelTier::Recommended,
            is_default: false,
            supports_temperature,
        }
    }

    #[test]
    fn test_request_includes_temperature_when_model_supports_it() {
        let p = OpenAIProvider::new_with_model(&temperature_test_model(true));
        let msgs = vec![ProviderMessage { role: "user".into(), content: "hi".into() }];
        let body = p.build_chat_request(&msgs, &None, false, Some(0.2));
        let json = serde_json::to_value(&body).unwrap();
        let t = json["temperature"].as_f64().expect("temperature should be a number");
        assert!((t - 0.2).abs() < 1e-5, "temperature should be ~0.2, got {t}");
    }

    #[test]
    fn test_request_drops_temperature_when_model_rejects_it() {
        // Current models 400 on (or ignore) a custom temperature.
        for p in [OpenAIProvider::new(), OpenAIProvider::new_with_model(&temperature_test_model(false))] {
            let msgs = vec![ProviderMessage { role: "user".into(), content: "hi".into() }];
            let body = p.build_chat_request(&msgs, &None, false, Some(0.2));
            let json = serde_json::to_value(&body).unwrap();
            assert!(json.get("temperature").is_none(), "temperature must be dropped");
        }
    }

    #[test]
    fn test_chat_request_omits_temperature_when_none() {
        let p = OpenAIProvider::new();
        let msgs = vec![ProviderMessage { role: "user".into(), content: "hi".into() }];
        let body = p.build_chat_request(&msgs, &None, false, None);
        let json = serde_json::to_value(&body).unwrap();
        assert!(json.get("temperature").is_none(), "no temperature field when None");
    }
}

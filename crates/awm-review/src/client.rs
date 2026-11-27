//! Client of the `llama-server` HTTP API.

use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::{Result, ReviewError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: Role,
    pub content: String,
}

impl ChatMessage {
    pub fn new(role: Role, content: impl Into<String>) -> Self {
        Self {
            role,
            content: content.into(),
        }
    }
}

/// A chat completion; the server renders the model's chat template.
#[derive(Debug, Clone, PartialEq)]
pub struct CompletionRequest {
    pub messages: Vec<ChatMessage>,
    pub temperature: f32,
    pub top_p: f32,
    pub max_tokens: u32,
    /// Server slot to run on, so a second pass reuses the first pass's cache.
    pub slot: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Completion {
    pub text: String,
    pub prompt_tokens: u32,
    /// Prompt tokens served from the prompt cache.
    pub cached_tokens: u32,
    pub completion_tokens: u32,
    /// The slot that ran the request.
    pub slot: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct LlamaServerClient {
    http: reqwest::Client,
    base_url: String,
    api_key: String,
}

impl LlamaServerClient {
    /// A client for the server at `base_url`, such as `http://127.0.0.1:8080`.
    pub fn new(base_url: impl Into<String>, api_key: impl Into<String>) -> Self {
        Self {
            http: reqwest::Client::new(),
            base_url: base_url.into(),
            api_key: api_key.into(),
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Whether the server has loaded its model and accepts requests.
    pub async fn health(&self) -> Result<bool> {
        let _ = (&self.http, &self.api_key);
        Err(ReviewError::Unimplemented("the llama-server health check"))
    }

    /// Runs a completion, streaming it and calling `on_tokens` with the count
    /// of generated tokens so far. Stops the request when `cancel` fires.
    pub async fn complete(
        &self,
        request: &CompletionRequest,
        on_tokens: &(dyn Fn(u32) + Send + Sync),
        cancel: &CancellationToken,
    ) -> Result<Completion> {
        let _ = (request, on_tokens, cancel);
        Err(ReviewError::Unimplemented("llama-server completions"))
    }
}

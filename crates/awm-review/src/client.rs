//! Client of the `llama-server` HTTP API: chat templates, tokenization,
//! streamed completions and slot files.

use std::time::Duration;

use futures::StreamExt;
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
    /// Whether generation stopped at `max_tokens` instead of at the end of
    /// the model's turn.
    pub truncated: bool,
}

/// Progress of a streamed completion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamEvent {
    /// Prompt tokens in the slot so far, cached ones included.
    Prompt { processed: u32, total: u32 },
    /// Tokens generated so far.
    Generated { tokens: u32 },
}

/// Longest silence of the server within a response. A streamed completion
/// reports prompt progress per batch, so this bounds one batch, not the
/// whole prompt.
const IDLE_TIMEOUT: Duration = Duration::from_secs(600);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone)]
pub struct LlamaServerClient {
    http: reqwest::Client,
    base_url: String,
    api_key: String,
}

#[derive(Serialize)]
struct CompletionBody<'a> {
    prompt: &'a str,
    n_predict: u32,
    temperature: f32,
    top_p: f32,
    /// Only temperature and then nucleus sampling, as in the reference
    /// implementation; llama-server's other default samplers stay off.
    samplers: [&'static str; 2],
    id_slot: i64,
    cache_prompt: bool,
    stream: bool,
    return_progress: bool,
}

#[derive(Deserialize)]
struct StreamMessage {
    #[serde(default)]
    content: String,
    #[serde(default)]
    stop: bool,
    #[serde(default)]
    id_slot: Option<i64>,
    #[serde(default)]
    tokens_predicted: u32,
    #[serde(default)]
    tokens_evaluated: u32,
    #[serde(default)]
    tokens_cached: u32,
    #[serde(default)]
    stop_type: Option<String>,
    #[serde(default)]
    prompt_progress: Option<PromptProgress>,
    #[serde(default)]
    error: Option<ServerError>,
}

#[derive(Deserialize)]
struct PromptProgress {
    total: u32,
    processed: u32,
}

#[derive(Deserialize)]
struct ErrorEnvelope {
    error: ServerError,
}

#[derive(Deserialize)]
struct ServerError {
    #[serde(default)]
    message: String,
    #[serde(default, rename = "type")]
    kind: Option<String>,
}

impl ServerError {
    fn into_review_error(self, status: u16) -> ReviewError {
        let kind = self.kind.map(|k| format!(" ({k})")).unwrap_or_default();
        ReviewError::Server(format!("{status}{kind}: {}", self.message))
    }
}

impl LlamaServerClient {
    /// A client for the server at `base_url`, such as `http://127.0.0.1:8080`.
    pub fn new(base_url: impl Into<String>, api_key: impl Into<String>) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(IDLE_TIMEOUT)
            .build()
            .expect("the HTTP client needs no unavailable system resource");
        Self {
            http,
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            api_key: api_key.into(),
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.http
            .request(method, format!("{}{path}", self.base_url))
            .bearer_auth(&self.api_key)
    }

    async fn send(&self, request: reqwest::RequestBuilder) -> Result<reqwest::Response> {
        let response = request.send().await?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let body = response.text().await?;
        Err(match serde_json::from_str::<ErrorEnvelope>(&body) {
            Ok(envelope) => envelope.error.into_review_error(status.as_u16()),
            Err(_) => ReviewError::Server(format!("{status}: {}", body.trim())),
        })
    }

    async fn post_json<B: Serialize + ?Sized, R: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<R> {
        let response = self
            .send(self.request(reqwest::Method::POST, path).json(body))
            .await?;
        Ok(response.json().await?)
    }

    /// Whether the server has loaded its model and accepts requests. A
    /// server that is still starting, or not listening yet, is not healthy.
    pub async fn health(&self) -> Result<bool> {
        let response = match self.request(reqwest::Method::GET, "/health").send().await {
            Ok(response) => response,
            Err(error) if error.is_connect() => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        match response.status() {
            status if status.is_success() => Ok(true),
            reqwest::StatusCode::SERVICE_UNAVAILABLE => Ok(false),
            status => Err(ReviewError::Server(format!(
                "health check answered {status}"
            ))),
        }
    }

    /// Renders `messages` with the model's chat template, ending with the
    /// opened assistant turn.
    pub async fn apply_template(&self, messages: &[ChatMessage]) -> Result<String> {
        #[derive(Serialize)]
        struct Body<'a> {
            messages: &'a [ChatMessage],
        }
        #[derive(Deserialize)]
        struct Reply {
            prompt: String,
        }
        let reply: Reply = self
            .post_json("/apply-template", &Body { messages })
            .await?;
        Ok(reply.prompt)
    }

    /// Tokens of `text` in the server's vocabulary, with special tokens in the
    /// text recognized.
    pub async fn count_tokens(&self, text: &str) -> Result<u32> {
        #[derive(Deserialize)]
        struct Reply {
            tokens: Vec<serde_json::Value>,
        }
        let body =
            serde_json::json!({ "content": text, "add_special": false, "parse_special": true });
        let reply: Reply = self.post_json("/tokenize", &body).await?;
        u32::try_from(reply.tokens.len())
            .map_err(|_| ReviewError::InvalidInput("text too long".into()))
    }

    /// Runs a completion, streaming it and calling `on_tokens` with the count
    /// of generated tokens so far. Stops the request when `cancel` fires.
    pub async fn complete(
        &self,
        request: &CompletionRequest,
        on_tokens: &(dyn Fn(u32) + Send + Sync),
        cancel: &CancellationToken,
    ) -> Result<Completion> {
        let prompt = cancellable(cancel, self.apply_template(&request.messages)).await?;
        let on_event = |event| {
            if let StreamEvent::Generated { tokens } = event {
                on_tokens(tokens);
            }
        };
        self.complete_prompt(&prompt, request, &on_event, cancel)
            .await
    }

    /// Like [`complete`](Self::complete) for a prompt that is already
    /// rendered; `request.messages` is ignored. Reports prompt processing as
    /// well as generation.
    pub async fn complete_prompt(
        &self,
        prompt: &str,
        request: &CompletionRequest,
        on_event: &(dyn Fn(StreamEvent) + Send + Sync),
        cancel: &CancellationToken,
    ) -> Result<Completion> {
        let body = CompletionBody {
            prompt,
            n_predict: request.max_tokens,
            temperature: request.temperature,
            top_p: request.top_p,
            samplers: ["temperature", "top_p"],
            id_slot: request.slot.map_or(-1, i64::from),
            cache_prompt: true,
            stream: true,
            return_progress: true,
        };
        let send = self.send(
            self.request(reqwest::Method::POST, "/completion")
                .json(&body),
        );
        let response = cancellable(cancel, send).await?;

        let mut stream = response.bytes_stream();
        let mut lines = LineBuffer::default();
        let mut text = String::new();
        loop {
            let chunk = tokio::select! {
                biased;
                () = cancel.cancelled() => return Err(ReviewError::Cancelled),
                chunk = stream.next() => chunk,
            };
            let Some(chunk) = chunk else {
                return Err(ReviewError::Server(
                    "the completion stream ended before its final message".into(),
                ));
            };
            for line in lines.push(&chunk?) {
                // Other lines are blank separators and `:` keep-alive comments.
                let Some(data) = line.strip_prefix("data:").map(str::trim) else {
                    continue;
                };
                if data == "[DONE]" {
                    continue;
                }
                let message: StreamMessage = serde_json::from_str(data).map_err(|error| {
                    ReviewError::Server(format!("unexpected stream message: {error}"))
                })?;
                if let Some(error) = message.error {
                    return Err(error.into_review_error(500));
                }
                if let Some(progress) = message.prompt_progress {
                    on_event(StreamEvent::Prompt {
                        processed: progress.processed,
                        total: progress.total,
                    });
                }
                text.push_str(&message.content);
                if message.tokens_predicted > 0 {
                    on_event(StreamEvent::Generated {
                        tokens: message.tokens_predicted,
                    });
                }
                if message.stop {
                    return Ok(Completion {
                        text,
                        prompt_tokens: message.tokens_evaluated,
                        cached_tokens: message.tokens_cached,
                        completion_tokens: message.tokens_predicted,
                        slot: message.id_slot.and_then(|id| u32::try_from(id).ok()),
                        truncated: message.stop_type.as_deref() == Some("limit"),
                    });
                }
            }
        }
    }

    /// Saves the prompt cache of `slot` to `filename` in the server's slot
    /// directory.
    pub async fn save_slot(&self, slot: u32, filename: &str) -> Result<()> {
        self.slot_action(slot, "save", filename).await
    }

    /// Loads the prompt cache of `slot` from `filename` in the server's slot
    /// directory.
    pub async fn restore_slot(&self, slot: u32, filename: &str) -> Result<()> {
        self.slot_action(slot, "restore", filename).await
    }

    async fn slot_action(&self, slot: u32, action: &str, filename: &str) -> Result<()> {
        let path = format!("/slots/{slot}?action={action}");
        let request = self
            .request(reqwest::Method::POST, &path)
            .json(&serde_json::json!({ "filename": filename }));
        self.send(request).await.map(drop)
    }
}

pub(crate) async fn cancellable<T>(
    cancel: &CancellationToken,
    request: impl Future<Output = Result<T>>,
) -> Result<T> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(ReviewError::Cancelled),
        result = request => result,
    }
}

/// Splits a byte stream into lines. Lines are decoded only once complete,
/// so characters split across chunks stay intact.
#[derive(Default)]
struct LineBuffer {
    pending: Vec<u8>,
}

impl LineBuffer {
    fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        self.pending.extend_from_slice(chunk);
        let Some(last) = self.pending.iter().rposition(|&b| b == b'\n') else {
            return Vec::new();
        };
        let rest = self.pending.split_off(last + 1);
        let complete = std::mem::replace(&mut self.pending, rest);
        complete[..last]
            .split(|&b| b == b'\n')
            .map(|line| {
                String::from_utf8_lossy(line.strip_suffix(b"\r").unwrap_or(line)).into_owned()
            })
            .collect()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// An HTTP server that answers one request per connection with the next
    /// canned response, and hands out each request it read.
    pub(crate) struct FakeServer {
        pub url: String,
        pub requests: tokio::sync::mpsc::UnboundedReceiver<String>,
    }

    pub(crate) async fn fake_server(responses: Vec<String>) -> FakeServer {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (sender, requests) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            for response in responses {
                let (mut socket, _) = listener.accept().await.unwrap();
                sender.send(read_request(&mut socket).await).unwrap();
                socket.write_all(response.as_bytes()).await.unwrap();
                socket.shutdown().await.unwrap();
            }
        });
        FakeServer { url, requests }
    }

    async fn read_request(socket: &mut tokio::net::TcpStream) -> String {
        let mut data = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let n = socket.read(&mut buf).await.unwrap();
            data.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&data);
            if let Some(head_end) = text.find("\r\n\r\n") {
                let length = text[..head_end]
                    .lines()
                    .find_map(|line| {
                        let line = line.to_ascii_lowercase();
                        let value = line.strip_prefix("content-length:")?;
                        value.trim().parse::<usize>().ok()
                    })
                    .unwrap_or(0);
                if data.len() >= head_end + 4 + length {
                    break;
                }
            }
            if n == 0 {
                break;
            }
        }
        String::from_utf8(data).unwrap()
    }

    /// The JSON body of a recorded request.
    pub(crate) fn body(request: &str) -> serde_json::Value {
        serde_json::from_str(&request[request.find("\r\n\r\n").unwrap() + 4..]).unwrap()
    }

    pub(crate) fn json_response(status: u16, body: &str) -> String {
        format!(
            "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
             connection: close\r\n\r\n{body}",
            body.len()
        )
    }

    /// A streamed completion of `text`, one event per word, after a
    /// keep-alive comment and a prompt progress event.
    pub(crate) fn completion_response(text: &str, prompt_tokens: u32) -> String {
        let mut events = vec![serde_json::json!({
            "content": "", "stop": false, "tokens_predicted": 0,
            "prompt_progress": {"total": prompt_tokens, "cache": 0, "processed": prompt_tokens}
        })];
        let pieces: Vec<&str> = text.split_inclusive(' ').collect();
        for (i, piece) in pieces.iter().enumerate() {
            events.push(serde_json::json!({
                "content": piece, "stop": false, "tokens_predicted": i + 1
            }));
        }
        events.push(serde_json::json!({
            "content": "", "stop": true, "stop_type": "eos", "id_slot": 0,
            "tokens_predicted": pieces.len(), "tokens_evaluated": prompt_tokens, "tokens_cached": 0
        }));
        let mut body = String::from(":\n\n");
        for event in events {
            body.push_str(&format!("data: {event}\n\n"));
        }
        format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{body}"
        )
    }

    pub(crate) fn template_response(prompt: &str) -> String {
        json_response(200, &serde_json::json!({ "prompt": prompt }).to_string())
    }

    pub(crate) fn tokenize_response(count: usize) -> String {
        json_response(
            200,
            &serde_json::json!({ "tokens": vec![1; count] }).to_string(),
        )
    }

    fn request() -> CompletionRequest {
        CompletionRequest {
            messages: vec![ChatMessage::new(Role::User, "hi")],
            temperature: 0.4,
            top_p: 0.95,
            max_tokens: 16,
            slot: Some(1),
        }
    }

    #[tokio::test]
    async fn streams_a_completion() {
        let mut server = fake_server(vec![
            template_response("PROMPT"),
            completion_response("Hello wörld, again", 9),
        ])
        .await;
        let counts = std::sync::Mutex::new(Vec::new());
        let completion = LlamaServerClient::new(&server.url, "secret")
            .complete(
                &request(),
                &|n| counts.lock().unwrap().push(n),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(completion.text, "Hello wörld, again");
        assert_eq!(
            (completion.prompt_tokens, completion.completion_tokens),
            (9, 3)
        );
        assert_eq!(completion.slot, Some(0));
        assert!(!completion.truncated);
        assert_eq!(*counts.lock().unwrap(), [1, 2, 3, 3]);

        let template = server.requests.recv().await.unwrap();
        assert!(template.starts_with("POST /apply-template "));
        assert!(
            template
                .to_ascii_lowercase()
                .contains("authorization: bearer secret")
        );
        assert_eq!(body(&template)["messages"][0]["content"], "hi");
        let sent = body(&server.requests.recv().await.unwrap());
        assert_eq!(sent["prompt"], "PROMPT");
        assert_eq!(sent["id_slot"], 1);
        assert_eq!(sent["cache_prompt"], true);
        assert_eq!(
            sent["samplers"],
            serde_json::json!(["temperature", "top_p"])
        );
    }

    #[tokio::test]
    async fn reports_server_errors() {
        let server = fake_server(vec![json_response(
            400,
            r#"{"error":{"code":400,"message":"too long","type":"exceed_context_size_error"}}"#,
        )])
        .await;
        let error = LlamaServerClient::new(&server.url, "k")
            .complete_prompt("P", &request(), &|_| {}, &CancellationToken::new())
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "llama-server: 400 (exceed_context_size_error): too long"
        );
    }

    #[tokio::test]
    async fn cancellation_stops_the_request() {
        // A server that accepts the connection but never answers.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let _server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            tokio::time::sleep(Duration::from_secs(60)).await;
            drop(socket);
        });
        let cancel = CancellationToken::new();
        let trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            trigger.cancel();
        });
        let error = LlamaServerClient::new(url, "k")
            .complete_prompt("P", &request(), &|_| {}, &cancel)
            .await
            .unwrap_err();
        assert!(matches!(error, ReviewError::Cancelled));
    }

    #[tokio::test]
    async fn health_of_a_server_that_is_not_listening() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        assert!(!LlamaServerClient::new(url, "k").health().await.unwrap());
    }

    #[test]
    fn line_buffer_keeps_split_characters() {
        let mut buffer = LineBuffer::default();
        let bytes = "data: ö\n\nrest".as_bytes();
        assert!(buffer.push(&bytes[..7]).is_empty());
        assert_eq!(buffer.push(&bytes[7..]), ["data: ö", ""]);
        assert_eq!(buffer.push(b"\n"), ["rest"]);
    }
}

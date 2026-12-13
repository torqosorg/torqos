//! HTTP/1.1 client from `torq-agent-service` to `torq-model-proxy` on 127.0.0.1 (ADR-064).
//!
//! Speaks both wire dialects directly over plain loopback TCP (the proxy handles TLS, API-key
//! substitution from TorqOS Secrets, egress filtering, and the activity record):
//! - Anthropic Messages API (`POST /v1/messages`, `x-api-key: <placeholder>`)
//! - OpenAI Chat Completions API (`POST /openai/v1/chat/completions`, `/openrouter/v1/chat/completions`,
//!   `/custom/v1/chat/completions` with `Authorization: Bearer <placeholder>`, and `/local/v1/chat/completions`
//!   with no key for `torq-llm`).
//!
//! Supports both streaming SSE (`text/event-stream`) and whole JSON (`application/json`) responses,
//! chunked and content-length framing, and checks a cancellation flag continuously so `Stop` or client
//! disconnect aborts promptly. No `unsafe`, no extra HTTP crate dependencies.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use torq_wire::secrets::MODEL_KEY_PLACEHOLDER;

/// Maximum response body size read from the model proxy (8 MiB).
const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
/// Poll interval on the TCP stream while checking the cancellation flag.
const POLL: Duration = Duration::from_millis(200);
/// Connect timeout to the local proxy.
const CONNECT_WAIT: Duration = Duration::from_secs(10);
/// Maximum tokens requested per model turn.
const MAX_TOKENS: u32 = 4096;

/// Which model provider the internal TorqOS agent talks to through `torq-model-proxy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Anthropic,
    OpenAi,
    OpenRouter,
    Custom,
    Local,
}

impl Provider {
    pub fn named(s: &str) -> Option<Self> {
        match s {
            "anthropic" => Some(Self::Anthropic),
            "openai" => Some(Self::OpenAi),
            "openrouter" => Some(Self::OpenRouter),
            "custom" => Some(Self::Custom),
            "local" => Some(Self::Local),
            _ => None,
        }
    }

    pub fn path(self) -> &'static str {
        match self {
            Self::Anthropic => "/v1/messages",
            Self::OpenAi => "/openai/v1/chat/completions",
            Self::OpenRouter => "/openrouter/v1/chat/completions",
            Self::Custom => "/custom/v1/chat/completions",
            Self::Local => "/local/v1/chat/completions",
        }
    }

    pub fn is_anthropic(self) -> bool {
        matches!(self, Self::Anthropic)
    }

    /// The placeholder authentication header sent to `torq-model-proxy` (none for local `torq-llm`).
    pub fn auth_header(self) -> Option<(&'static str, String)> {
        match self {
            Self::Local => None,
            Self::Anthropic => Some(("x-api-key", MODEL_KEY_PLACEHOLDER.to_string())),
            Self::OpenAi | Self::OpenRouter | Self::Custom => {
                Some(("Authorization", format!("Bearer {MODEL_KEY_PLACEHOLDER}")))
            }
        }
    }
}

/// A tool call requested by the model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub input: Value,
}

/// One message in the internal agent's conversation history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "lowercase")]
pub enum Message {
    User {
        text: String,
    },
    Assistant {
        #[serde(default)]
        text: String,
        #[serde(default)]
        tool_calls: Vec<ToolCall>,
    },
    Tool {
        call_id: String,
        name: String,
        output: String,
    },
}

/// A tool offered to the model.
#[derive(Debug, Clone)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub schema: Value,
}

/// What one model call returned: assistant text and any requested tool calls.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TurnResult {
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
}

/// Sentinel error message when the call was cancelled by `Stop` or client disconnect.
pub const CANCELLED: &str = "__torq_cancelled__";

/// Build the JSON request body for `provider`.
pub fn build_body(provider: Provider, model: &str, system: &str, messages: &[Message], tools: &[ToolSpec], max_tokens: u32) -> Value {
    if provider.is_anthropic() {
        let mut msgs = Vec::new();
        let mut i = 0;
        while i < messages.len() {
            match &messages[i] {
                Message::User { text } => {
                    msgs.push(json!({ "role": "user", "content": text }));
                    i += 1;
                }
                Message::Assistant { text, tool_calls } => {
                    let mut blocks = Vec::new();
                    if !text.is_empty() {
                        blocks.push(json!({ "type": "text", "text": text }));
                    }
                    for tc in tool_calls {
                        blocks.push(json!({ "type": "tool_use", "id": tc.id, "name": tc.name, "input": tc.input }));
                    }
                    if blocks.is_empty() {
                        blocks.push(json!({ "type": "text", "text": "" }));
                    }
                    msgs.push(json!({ "role": "assistant", "content": blocks }));
                    i += 1;
                }
                Message::Tool { .. } => {
                    // Anthropic expects consecutive tool results grouped in one `user` message.
                    let mut blocks = Vec::new();
                    while let Some(Message::Tool { call_id, output, .. }) = messages.get(i) {
                        blocks.push(json!({
                            "type": "tool_result",
                            "tool_use_id": call_id,
                            "content": output,
                        }));
                        i += 1;
                    }
                    msgs.push(json!({ "role": "user", "content": blocks }));
                }
            }
        }
        let tool_defs: Vec<Value> = tools
            .iter()
            .map(|t| json!({ "name": t.name, "description": t.description, "input_schema": t.schema }))
            .collect();
        let mut body = json!({
            "model": model,
            "max_tokens": max_tokens,
            "stream": true,
            "system": system,
            "messages": msgs,
        });
        if !tool_defs.is_empty() {
            body["tools"] = Value::Array(tool_defs);
        }
        body
    } else {
        let mut msgs = vec![json!({ "role": "system", "content": system })];
        for m in messages {
            match m {
                Message::User { text } => msgs.push(json!({ "role": "user", "content": text })),
                Message::Assistant { text, tool_calls } => {
                    if tool_calls.is_empty() {
                        msgs.push(json!({ "role": "assistant", "content": text }));
                    } else {
                        let calls: Vec<Value> = tool_calls
                            .iter()
                            .map(|tc| {
                                json!({
                                    "id": tc.id,
                                    "type": "function",
                                    "function": {
                                        "name": tc.name,
                                        "arguments": tc.input.to_string(),
                                    }
                                })
                            })
                            .collect();
                        msgs.push(json!({
                            "role": "assistant",
                            "content": if text.is_empty() { Value::Null } else { Value::String(text.clone()) },
                            "tool_calls": calls,
                        }));
                    }
                }
                Message::Tool { call_id, name, output } => {
                    msgs.push(json!({
                        "role": "tool",
                        "tool_call_id": call_id,
                        "name": name,
                        "content": output,
                    }));
                }
            }
        }
        let tool_defs: Vec<Value> = tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.schema,
                    }
                })
            })
            .collect();
        let mut body = json!({
            "model": model,
            "stream": true,
            "stream_options": { "include_usage": true },
            "messages": msgs,
        });
        // Each answer bounded, as Anthropic's is: without it a model answers to the end of its context (a local one
        // took 467 s for 15,934 tokens in a VM test). OpenAI's own service takes the newer name only for its newer
        // models; OpenRouter and llama.cpp take `max_tokens`.
        let limit = if provider == Provider::OpenAi { "max_completion_tokens" } else { "max_tokens" };
        body[limit] = json!(max_tokens);
        if !tool_defs.is_empty() {
            body["tools"] = Value::Array(tool_defs);
        }
        body
    }
}

/// The most tokens naming a conversation may take: one short call, after its first answered turn (ADR-067).
pub const TITLE_TOKENS: u32 = 24;
/// How much of the answer the naming call is shown, in characters.
const TITLE_CONTEXT: usize = 1200;

/// What the naming call is asked, in words: the person's question's language, nothing but the name.
pub const TITLE_SYSTEM: &str = "Name this conversation in at most six words, in the language of the question, \
     no quotes, no markdown. Answer with the name alone.";

/// Send one request to `torq-model-proxy` at `proxy_addr` and stream text chunks via `on_text`, an answer bounded
/// by `MAX_TOKENS`.
#[allow(clippy::too_many_arguments)]
pub fn call_model(
    proxy_addr: SocketAddr,
    provider: Provider,
    model: &str,
    session_id: &str,
    system: &str,
    messages: &[Message],
    tools: &[ToolSpec],
    cancel: &AtomicBool,
    on_text: impl FnMut(&str),
) -> Result<TurnResult> {
    request(proxy_addr, provider, model, session_id, system, messages, tools, MAX_TOKENS, cancel, on_text)
}

/// Name a conversation: one bounded call with no tools, under the same session id as the answers (so the model
/// proxy's record lists it in that conversation), given the question and the first `TITLE_CONTEXT` characters of
/// the answer. The name itself is cleaned by the caller, which alone decides what a title may be.
#[allow(clippy::too_many_arguments)]
pub fn name_conversation(
    proxy_addr: SocketAddr,
    provider: Provider,
    model: &str,
    session_id: &str,
    question: &str,
    answer: &str,
    cancel: &AtomicBool,
) -> Result<String> {
    let shown: String = answer.chars().take(TITLE_CONTEXT).collect();
    let messages = [Message::User { text: format!("Question: {}\nAnswer: {}", question.trim(), shown.trim()) }];
    request(proxy_addr, provider, model, session_id, TITLE_SYSTEM, &messages, &[], TITLE_TOKENS, cancel, |_| {}).map(|r| r.text)
}

/// Send one request to `torq-model-proxy` at `proxy_addr` and stream text chunks via `on_text`.
#[allow(clippy::too_many_arguments)]
fn request(
    proxy_addr: SocketAddr,
    provider: Provider,
    model: &str,
    session_id: &str,
    system: &str,
    messages: &[Message],
    tools: &[ToolSpec],
    max_tokens: u32,
    cancel: &AtomicBool,
    mut on_text: impl FnMut(&str),
) -> Result<TurnResult> {
    if cancel.load(Ordering::Relaxed) {
        bail!("{CANCELLED}");
    }
    let payload = build_body(provider, model, system, messages, tools, max_tokens).to_string();
    let mut stream = TcpStream::connect_timeout(&proxy_addr, CONNECT_WAIT)
        .with_context(|| format!("could not connect to TorqOS's model proxy at {proxy_addr}"))?;
    stream.set_read_timeout(Some(POLL))?;
    stream.set_write_timeout(Some(Duration::from_secs(30)))?;

    let mut req = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nAccept: text/event-stream, application/json\r\nConnection: close\r\nx-torq-session: {}\r\nContent-Length: {}\r\n",
        provider.path(),
        proxy_addr,
        session_id,
        payload.len()
    );
    if provider.is_anthropic() {
        req.push_str("anthropic-version: 2023-06-01\r\n");
    }
    if let Some((h, v)) = provider.auth_header() {
        req.push_str(&format!("{h}: {v}\r\n"));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).context("sending request head to model proxy")?;
    stream.write_all(payload.as_bytes()).context("sending request body to model proxy")?;
    stream.flush()?;

    let mut reader = BufReader::new(stream);
    let status_line = read_line_cancel(&mut reader, cancel)?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .with_context(|| format!("unexpected HTTP status line from model proxy: {status_line:?}"))?;

    let mut content_type = String::new();
    let mut chunked = false;
    let mut content_length: Option<usize> = None;
    loop {
        let line = read_line_cancel(&mut reader, cancel)?;
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let k = k.trim().to_ascii_lowercase();
            let v = v.trim();
            match k.as_str() {
                "content-type" => content_type = v.to_ascii_lowercase(),
                "transfer-encoding" if v.to_ascii_lowercase().contains("chunked") => chunked = true,
                "content-length" => content_length = v.parse().ok(),
                _ => {}
            }
        }
    }

    if status != 200 {
        let body = read_body_bytes(&mut reader, chunked, content_length, cancel)?;
        let text = String::from_utf8_lossy(&body);
        if let Ok(v) = serde_json::from_str::<Value>(&text) {
            if let Some(msg) = v["error"]["message"].as_str().or_else(|| v["message"].as_str()) {
                bail!("{msg}");
            }
        }
        let plain = text.trim();
        if plain.is_empty() {
            bail!("model proxy returned HTTP {status}");
        }
        bail!("{plain}");
    }

    if content_type.contains("text/event-stream") {
        let mut sse = SseParser::new(provider);
        read_body_stream(&mut reader, chunked, content_length, cancel, |chunk| {
            sse.feed(chunk, &mut on_text)
        })?;
        sse.finish(&mut on_text)
    } else {
        let body = read_body_bytes(&mut reader, chunked, content_length, cancel)?;
        let result = parse_whole_json(provider, &body)?;
        if !result.text.is_empty() {
            on_text(&result.text);
        }
        Ok(result)
    }
}

fn read_line_cancel(reader: &mut BufReader<TcpStream>, cancel: &AtomicBool) -> Result<String> {
    let mut line = String::new();
    loop {
        if cancel.load(Ordering::Relaxed) {
            bail!("{CANCELLED}");
        }
        match reader.read_line(&mut line) {
            Ok(0) => {
                if line.is_empty() {
                    bail!("model proxy closed the connection unexpectedly");
                }
                return Ok(line);
            }
            Ok(_) => {
                if line.ends_with('\n') || line.len() > 64 * 1024 {
                    return Ok(line);
                }
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted) => {}
            Err(e) => return Err(e).context("reading from model proxy"),
        }
    }
}

fn read_exact_cancel(reader: &mut BufReader<TcpStream>, mut buf: &mut [u8], cancel: &AtomicBool) -> Result<()> {
    while !buf.is_empty() {
        if cancel.load(Ordering::Relaxed) {
            bail!("{CANCELLED}");
        }
        match reader.read(buf) {
            Ok(0) => bail!("model proxy closed the connection mid-body"),
            Ok(n) => buf = &mut buf[n..],
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted) => {}
            Err(e) => return Err(e).context("reading from model proxy"),
        }
    }
    Ok(())
}

fn read_body_stream(
    reader: &mut BufReader<TcpStream>,
    chunked: bool,
    content_length: Option<usize>,
    cancel: &AtomicBool,
    mut on_chunk: impl FnMut(&[u8]) -> Result<()>,
) -> Result<()> {
    let mut total = 0usize;
    if chunked {
        loop {
            let size_line = read_line_cancel(reader, cancel)?;
            let hex = size_line.split(';').next().unwrap_or("").trim();
            let size = usize::from_str_radix(hex, 16).with_context(|| format!("invalid chunk size {hex:?}"))?;
            if size == 0 {
                break;
            }
            total = total.saturating_add(size);
            if total > MAX_RESPONSE_BYTES {
                bail!("model response exceeded {MAX_RESPONSE_BYTES} bytes");
            }
            let mut left = size;
            let mut buf = [0u8; 8192];
            while left > 0 {
                let take = left.min(buf.len());
                read_exact_cancel(reader, &mut buf[..take], cancel)?;
                on_chunk(&buf[..take])?;
                left -= take;
            }
            let mut crlf = [0u8; 2];
            read_exact_cancel(reader, &mut crlf, cancel)?;
        }
    } else if let Some(mut left) = content_length {
        if left > MAX_RESPONSE_BYTES {
            bail!("model response exceeded {MAX_RESPONSE_BYTES} bytes");
        }
        let mut buf = [0u8; 8192];
        while left > 0 {
            let take = left.min(buf.len());
            read_exact_cancel(reader, &mut buf[..take], cancel)?;
            on_chunk(&buf[..take])?;
            left -= take;
        }
    } else {
        let mut buf = [0u8; 8192];
        loop {
            if cancel.load(Ordering::Relaxed) {
                bail!("{CANCELLED}");
            }
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    total = total.saturating_add(n);
                    if total > MAX_RESPONSE_BYTES {
                        bail!("model response exceeded {MAX_RESPONSE_BYTES} bytes");
                    }
                    on_chunk(&buf[..n])?;
                }
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted) => {}
                Err(e) => return Err(e).context("reading from model proxy"),
            }
        }
    }
    Ok(())
}

fn read_body_bytes(reader: &mut BufReader<TcpStream>, chunked: bool, content_length: Option<usize>, cancel: &AtomicBool) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    read_body_stream(reader, chunked, content_length, cancel, |chunk| {
        out.extend_from_slice(chunk);
        Ok(())
    })?;
    Ok(out)
}

/// Parse a non-streaming JSON response (Anthropic Messages or OpenAI Chat Completions).
fn parse_whole_json(provider: Provider, bytes: &[u8]) -> Result<TurnResult> {
    let v: Value = serde_json::from_slice(bytes).context("parsing JSON response from model")?;
    let mut result = TurnResult::default();
    if provider.is_anthropic() {
        for block in v["content"].as_array().into_iter().flatten() {
            match block["type"].as_str() {
                Some("text") => {
                    if let Some(t) = block["text"].as_str() {
                        result.text.push_str(t);
                    }
                }
                Some("tool_use") => {
                    let id = block["id"].as_str().unwrap_or("").to_string();
                    let name = block["name"].as_str().unwrap_or("").to_string();
                    let input = block["input"].clone();
                    if !name.is_empty() {
                        result.tool_calls.push(ToolCall { id, name, input });
                    }
                }
                _ => {}
            }
        }
    } else if let Some(msg) = v["choices"].as_array().and_then(|c| c.first()).map(|c| &c["message"]) {
        if let Some(t) = msg["content"].as_str() {
            result.text.push_str(t);
        }
        for tc in msg["tool_calls"].as_array().into_iter().flatten() {
            let id = tc["id"].as_str().unwrap_or("").to_string();
            let name = tc["function"]["name"].as_str().unwrap_or("").to_string();
            let args_str = tc["function"]["arguments"].as_str().unwrap_or("{}");
            let input = serde_json::from_str(args_str).unwrap_or_else(|_| json!({}));
            if !name.is_empty() {
                result.tool_calls.push(ToolCall { id, name, input });
            }
        }
    }
    Ok(result)
}

/// Incremental SSE parser for both Anthropic and OpenAI streaming formats.
struct SseParser {
    provider: Provider,
    buf: Vec<u8>,
    text: String,
    /// Tool calls indexed by stream block/tool index: `(id, name, raw_json_args)`.
    tools: BTreeMap<usize, (String, String, String)>,
    error: Option<String>,
}

impl SseParser {
    fn new(provider: Provider) -> Self {
        Self { provider, buf: Vec::new(), text: String::new(), tools: BTreeMap::new(), error: None }
    }

    fn feed(&mut self, bytes: &[u8], on_text: &mut impl FnMut(&str)) -> Result<()> {
        self.buf.extend_from_slice(bytes);
        while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
            let raw = self.buf.drain(..=pos).collect::<Vec<u8>>();
            let line = String::from_utf8_lossy(&raw);
            let line = line.trim_end_matches(['\r', '\n']);
            if let Some(data) = line.strip_prefix("data:") {
                let data = data.trim();
                if !data.is_empty() && data != "[DONE]" {
                    self.handle_data(data, on_text)?;
                }
            }
        }
        Ok(())
    }

    fn handle_data(&mut self, data: &str, on_text: &mut impl FnMut(&str)) -> Result<()> {
        let Ok(v) = serde_json::from_str::<Value>(data) else { return Ok(()) };
        if self.provider.is_anthropic() {
            match v["type"].as_str() {
                Some("content_block_start") => {
                    let idx = v["index"].as_u64().unwrap_or(0) as usize;
                    let block = &v["content_block"];
                    if block["type"].as_str() == Some("tool_use") {
                        let id = block["id"].as_str().unwrap_or("").to_string();
                        let name = block["name"].as_str().unwrap_or("").to_string();
                        self.tools.insert(idx, (id, name, String::new()));
                    }
                }
                Some("content_block_delta") => {
                    let idx = v["index"].as_u64().unwrap_or(0) as usize;
                    let delta = &v["delta"];
                    match delta["type"].as_str() {
                        Some("text_delta") => {
                            if let Some(t) = delta["text"].as_str() {
                                if !t.is_empty() {
                                    self.text.push_str(t);
                                    on_text(t);
                                }
                            }
                        }
                        Some("input_json_delta") => {
                            if let (Some(part), Some(entry)) = (delta["partial_json"].as_str(), self.tools.get_mut(&idx)) {
                                entry.2.push_str(part);
                            }
                        }
                        _ => {}
                    }
                }
                Some("error") => {
                    let msg = v["error"]["message"].as_str().unwrap_or("model returned a stream error");
                    self.error = Some(msg.to_string());
                }
                _ => {}
            }
        } else {
            if let Some(msg) = v["error"]["message"].as_str() {
                self.error = Some(msg.to_string());
                return Ok(());
            }
            if let Some(delta) = v["choices"].as_array().and_then(|c| c.first()).map(|c| &c["delta"]) {
                if let Some(t) = delta["content"].as_str() {
                    if !t.is_empty() {
                        self.text.push_str(t);
                        on_text(t);
                    }
                }
                for tc in delta["tool_calls"].as_array().into_iter().flatten() {
                    let idx = tc["index"].as_u64().unwrap_or(0) as usize;
                    let entry = self.tools.entry(idx).or_insert_with(|| (String::new(), String::new(), String::new()));
                    if let Some(id) = tc["id"].as_str() {
                        entry.0.push_str(id);
                    }
                    if let Some(name) = tc["function"]["name"].as_str() {
                        entry.1.push_str(name);
                    }
                    if let Some(args) = tc["function"]["arguments"].as_str() {
                        entry.2.push_str(args);
                    }
                }
            }
        }
        Ok(())
    }

    fn finish(mut self, on_text: &mut impl FnMut(&str)) -> Result<TurnResult> {
        if !self.buf.is_empty() {
            let leftover = std::mem::take(&mut self.buf);
            let line = String::from_utf8_lossy(&leftover);
            if let Some(data) = line.trim().strip_prefix("data:") {
                let data = data.trim();
                if !data.is_empty() && data != "[DONE]" {
                    self.handle_data(data, on_text)?;
                }
            }
        }
        if let Some(err) = self.error {
            bail!("{err}");
        }
        let mut tool_calls = Vec::new();
        for (i, (id, name, raw)) in self.tools {
            if name.is_empty() {
                continue;
            }
            let id = if id.is_empty() { format!("call_{i}") } else { id };
            let input = if raw.trim().is_empty() {
                json!({})
            } else {
                serde_json::from_str(&raw).unwrap_or_else(|_| json!({}))
            };
            tool_calls.push(ToolCall { id, name, input });
        }
        Ok(TurnResult { text: self.text, tool_calls })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn serve_once(response: String) -> (SocketAddr, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let head_end = loop {
                let n = s.read(&mut tmp).unwrap();
                buf.extend_from_slice(&tmp[..n]);
                if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break i + 4;
                }
            };
            let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
            let len: usize = head
                .lines()
                .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap()))
                .unwrap_or(0);
            while buf.len() < head_end + len {
                let n = s.read(&mut tmp).unwrap();
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
            }
            s.write_all(response.as_bytes()).unwrap();
            s.flush().unwrap();
            String::from_utf8_lossy(&buf).into_owned()
        });
        (addr, handle)
    }

    #[test]
    fn anthropic_streaming_text_and_tool_use() {
        let sse = "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Let me \"}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"check.\"}}\n\nevent: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu_1\",\"name\":\"show_alarms\",\"input\":{}}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{}\"}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
        let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{sse}", sse.len());
        let (addr, handle) = serve_once(resp);
        let cancel = AtomicBool::new(false);
        let mut streamed = Vec::new();
        let res = call_model(
            addr,
            Provider::Anthropic,
            "claude-sonnet-4-5",
            "s1",
            "sys",
            &[Message::User { text: "hi".into() }],
            &[],
            &cancel,
            |t| streamed.push(t.to_string()),
        )
        .unwrap();
        let got = handle.join().unwrap();
        assert!(got.starts_with("POST /v1/messages HTTP/1.1\r\n"));
        assert!(got.contains(&format!("x-api-key: {MODEL_KEY_PLACEHOLDER}\r\n")));
        assert!(got.contains("x-torq-session: s1\r\n"));
        assert_eq!(streamed, ["Let me ", "check."]);
        assert_eq!(res.text, "Let me check.");
        assert_eq!(res.tool_calls, [ToolCall { id: "tu_1".into(), name: "show_alarms".into(), input: json!({}) }]);
    }

    /// Every answer is bounded, by the name each service takes.
    #[test]
    fn each_answer_is_bounded() {
        let ask = [Message::User { text: "hi".into() }];
        assert_eq!(build_body(Provider::Anthropic, "m", "s", &ask, &[], MAX_TOKENS)["max_tokens"], MAX_TOKENS);
        assert_eq!(build_body(Provider::OpenAi, "m", "s", &ask, &[], TITLE_TOKENS)["max_completion_tokens"], TITLE_TOKENS, "a name is one short call");
        assert_eq!(build_body(Provider::Anthropic, "m", "s", &ask, &[], TITLE_TOKENS)["max_tokens"], TITLE_TOKENS);
        let openai = build_body(Provider::OpenAi, "m", "s", &ask, &[], MAX_TOKENS);
        assert!(openai["max_completion_tokens"] == MAX_TOKENS && openai.get("max_tokens").is_none(), "{openai}");
        for p in [Provider::OpenRouter, Provider::Custom, Provider::Local] {
            let b = build_body(p, "m", "s", &ask, &[], MAX_TOKENS);
            assert!(b["max_tokens"] == MAX_TOKENS && b.get("max_completion_tokens").is_none(), "{p:?}: {b}");
        }
    }

    /// Naming a conversation: one request, no tools, bounded short, under that conversation's id, with the
    /// question and the start of the answer. The name comes back raw; the service cleans it.
    #[test]
    fn a_conversation_is_named_by_one_short_call() {
        let body = r#"{"choices":[{"message":{"role":"assistant","content":"Flaky Wi-Fi"}}]}"#;
        let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        let (addr, handle) = serve_once(resp);
        let cancel = AtomicBool::new(false);
        let long = "x".repeat(TITLE_CONTEXT + 50);
        let name = name_conversation(addr, Provider::OpenAi, "m", "torq-1-2", "why is my wifi flaky?", &long, &cancel).unwrap();
        assert_eq!(name, "Flaky Wi-Fi");
        let got = handle.join().unwrap();
        assert!(got.contains("x-torq-session: torq-1-2\r\n"), "the record lists it in that conversation");
        assert!(got.starts_with("POST /openai/v1/chat/completions HTTP/1.1\r\n"));
        assert!(!got.contains("\"tools\""), "naming asks for no tools");
        let (_, payload) = got.split_once("\r\n\r\n").unwrap();
        let v: Value = serde_json::from_str(payload).unwrap();
        assert_eq!(v["max_completion_tokens"], TITLE_TOKENS);
        assert_eq!(v["messages"][0]["content"], TITLE_SYSTEM);
        let said = v["messages"][1]["content"].as_str().unwrap();
        assert!(said.starts_with("Question: why is my wifi flaky?\nAnswer: "), "{said}");
        assert!(said.ends_with(&"x".repeat(TITLE_CONTEXT)), "the answer is bounded");
    }

    #[test]
    fn openai_chunked_streaming_and_tool_calls() {
        let sse1 = "data: {\"choices\":[{\"delta\":{\"content\":\"Hi \"}}]}\n\n";
        let sse2 = "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"function\":{\"name\":\"run_command\",\"arguments\":\"{\\\"command\\\":\\\"uname\\\"}\"}}]}}]}\n\ndata: [DONE]\n\n";
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{sse1}\r\n{:x}\r\n{sse2}\r\n0\r\n\r\n",
            sse1.len(),
            sse2.len()
        );
        let (addr, handle) = serve_once(resp);
        let cancel = AtomicBool::new(false);
        let mut streamed = String::new();
        let res = call_model(
            addr,
            Provider::OpenAi,
            "gpt-4o",
            "s2",
            "sys",
            &[Message::User { text: "uname?".into() }],
            &[],
            &cancel,
            |t| streamed.push_str(t),
        )
        .unwrap();
        let got = handle.join().unwrap();
        assert!(got.starts_with("POST /openai/v1/chat/completions HTTP/1.1\r\n"));
        assert!(got.contains(&format!("Authorization: Bearer {MODEL_KEY_PLACEHOLDER}\r\n")));
        assert_eq!(streamed, "Hi ");
        assert_eq!(res.tool_calls, [ToolCall { id: "c1".into(), name: "run_command".into(), input: json!({"command": "uname"}) }]);
    }

    #[test]
    fn missing_key_401_extracts_plain_message() {
        let body = r#"{"type":"error","error":{"type":"authentication_error","message":"TorqOS has no Anthropic API key."}}"#;
        let resp = format!("HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        let (addr, _handle) = serve_once(resp);
        let cancel = AtomicBool::new(false);
        let err = call_model(addr, Provider::Anthropic, "m", "s", "sys", &[Message::User { text: "hi".into() }], &[], &cancel, |_| {}).unwrap_err();
        assert_eq!(err.to_string(), "TorqOS has no Anthropic API key.");
    }

    #[test]
    fn cancellation_aborts_immediately() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let _server = std::thread::spawn(move || {
            let (_s, _) = listener.accept().unwrap();
            std::thread::sleep(Duration::from_secs(5));
        });
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let c2 = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            c2.store(true, Ordering::Relaxed);
        });
        let err = call_model(addr, Provider::Local, "m", "s", "sys", &[Message::User { text: "hi".into() }], &[], &cancel, |_| {}).unwrap_err();
        assert_eq!(err.to_string(), CANCELLED);
    }
}

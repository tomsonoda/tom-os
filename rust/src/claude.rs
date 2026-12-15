// SPDX-License-Identifier: GPL-2.0-only
//! Calling Claude directly: the Messages API at api.anthropic.com over TLS
//! (tls.rs), with the API key kept on this machine (`/set key`). Chosen
//! with `/set llm anthropic`; otherwise the agent talks plain HTTP to a
//! gateway on a computer (tools/claude_gateway.py), which does what this
//! does there.
//!
//! The reply is streamed (server-sent events), so that a long one never
//! looks like a dead connection, and put together when it is complete.
//! Claude's whole reply is kept with the conversation and sent back as it
//! came: its thinking blocks must not be changed.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::agent::{Message, ToolCall};
use crate::http::{self, Target};
use crate::json::{self, Json};
use crate::rt::lossy;

pub const HOST: &str = "api.anthropic.com";
pub const DEFAULT_MODEL: &str = "claude-opus-5-5";
const MAX_TOKENS: u32 = 64000;

/// Appends `s` as a JSON string, made valid UTF-8 first (the API requires
/// it; what an app printed may not be).
fn text(out: &mut Vec<u8>, s: &[u8]) {
    match core::str::from_utf8(s) {
        Ok(_) => json::quote(out, s),
        Err(_) => json::quote(out, lossy(s).as_bytes()),
    }
}

/// The tools, from the chat completions form (prompts/tools.json).
fn tools(from: &str) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(b'[');
    let list = json::parse(from.as_bytes()).unwrap_or(Json::Arr(Vec::new()));
    for (i, t) in list.items().iter().filter_map(|t| t.get("function")).enumerate() {
        if i > 0 {
            out.push(b',');
        }
        out.extend_from_slice(b"{\"name\":");
        json::write(&mut out, t.get("name").unwrap_or(&Json::Null));
        out.extend_from_slice(b",\"description\":");
        json::write(&mut out, t.get("description").unwrap_or(&Json::Str(Vec::new())));
        out.extend_from_slice(b",\"input_schema\":");
        match t.get("parameters") {
            Some(p) => json::write(&mut out, p),
            None => out.extend_from_slice(b"{\"type\":\"object\",\"properties\":{}}"),
        }
        // (whole apps are written as tool input: stream it as it comes)
        out.extend_from_slice(b",\"eager_input_streaming\":true}");
    }
    out.push(b']');
    out
}

/// The messages: tool results go back as blocks of a user message, all of
/// one turn's together.
fn messages(conv: &[Message]) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 * 1024);
    out.push(b'[');
    let mut open_user = false;
    let close_user = |out: &mut Vec<u8>, open: &mut bool| {
        if *open {
            out.extend_from_slice(b"]}");
            *open = false;
        }
    };
    for m in conv {
        match m.role {
            "user" | "tool" => {
                if !open_user {
                    if out.len() > 1 {
                        out.push(b',');
                    }
                    out.extend_from_slice(b"{\"role\":\"user\",\"content\":[");
                    open_user = true;
                } else {
                    out.push(b',');
                }
                let content = m.content.as_deref().unwrap_or(b"");
                if let Some(id) = &m.tool_call_id {
                    out.extend_from_slice(b"{\"type\":\"tool_result\",\"tool_use_id\":");
                    text(&mut out, id);
                    out.extend_from_slice(b",\"content\":");
                    text(&mut out, if content.is_empty() { b"(no output)" } else { content });
                    if content.starts_with(b"error:") {
                        out.extend_from_slice(b",\"is_error\":true");
                    }
                    out.push(b'}');
                } else {
                    out.extend_from_slice(b"{\"type\":\"text\",\"text\":");
                    text(&mut out, content);
                    out.push(b'}');
                }
            }
            _ => {
                close_user(&mut out, &mut open_user);
                if out.len() > 1 {
                    out.push(b',');
                }
                out.extend_from_slice(b"{\"role\":\"assistant\",\"content\":");
                if let Some(raw) = &m.raw {
                    out.extend_from_slice(raw); // exactly as it came
                } else {
                    // (a reply from a gateway, before /set llm anthropic)
                    out.push(b'[');
                    let mut first = true;
                    if let Some(c) = m.content.as_deref().filter(|c| !c.is_empty()) {
                        out.extend_from_slice(b"{\"type\":\"text\",\"text\":");
                        text(&mut out, c);
                        out.push(b'}');
                        first = false;
                    }
                    for call in &m.calls {
                        if !first {
                            out.push(b',');
                        }
                        first = false;
                        out.extend_from_slice(b"{\"type\":\"tool_use\",\"id\":");
                        text(&mut out, &call.id);
                        out.extend_from_slice(b",\"name\":");
                        text(&mut out, &call.name);
                        out.extend_from_slice(b",\"input\":");
                        match json::parse(&call.args).filter(Json::is_object) {
                            Some(input) => json::write(&mut out, &input),
                            None => out.extend_from_slice(b"{}"),
                        }
                        out.push(b'}');
                    }
                    if first {
                        out.extend_from_slice(b"{\"type\":\"text\",\"text\":\"(no reply)\"}");
                    }
                    out.push(b']');
                }
                out.push(b'}');
            }
        }
    }
    close_user(&mut out, &mut open_user);
    out.push(b']');
    out
}

/// What is asked: the request body.
pub fn request(model: &[u8], effort: &str, system: &[u8], conv: &[Message], tool_list: Option<&str>) -> Vec<u8> {
    let mut b = Vec::with_capacity(32 * 1024);
    b.push(b'{');
    json::field(&mut b, "model", model);
    b.extend_from_slice(format!(",\"max_tokens\":{MAX_TOKENS},\"stream\":true").as_bytes());
    b.extend_from_slice(b",\"thinking\":{\"type\":\"adaptive\"}");
    b.extend_from_slice(format!(",\"output_config\":{{\"effort\":\"{effort}\"}}").as_bytes());
    if model == DEFAULT_MODEL.as_bytes() {
        // if a safety classifier declines, the API answers with the model it picks
        b.extend_from_slice(b",\"fallbacks\":\"default\"");
    }
    b.extend_from_slice(b",\"system\":");
    text(&mut b, system);
    b.extend_from_slice(b",\"messages\":");
    b.extend_from_slice(&messages(conv));
    if let Some(t) = tool_list {
        b.extend_from_slice(b",\"tools\":");
        b.extend_from_slice(&tools(t));
    }
    b.push(b'}');
    b
}

/// One content block as it streams in.
struct Block {
    start: Json,
    text: Vec<u8>,
    thinking: Vec<u8>,
    signature: Vec<u8>,
    input: Vec<u8>,
}

fn kind(j: &Json) -> &[u8] {
    j.get("type").and_then(Json::as_str).unwrap_or(b"")
}

fn str_of<'a>(j: &'a Json, key: &str) -> &'a [u8] {
    j.get(key).and_then(Json::as_str).unwrap_or(b"")
}

/// Puts the streamed events together into the reply.
pub fn reply(events: &[u8]) -> Result<Message, String> {
    let mut blocks: Vec<Block> = Vec::new();
    let mut stop: Vec<u8> = Vec::new();
    for line in events.split(|&c| c == b'\n') {
        let Some(data) = line.strip_prefix(b"data:") else { continue };
        let Some(e) = json::parse(data) else { continue };
        match kind(&e) {
            b"content_block_start" => {
                let start = e.get("content_block").cloned().unwrap_or(Json::Null);
                blocks.push(Block {
                    text: str_of(&start, "text").to_vec(),
                    thinking: str_of(&start, "thinking").to_vec(),
                    signature: str_of(&start, "signature").to_vec(),
                    input: Vec::new(),
                    start,
                });
            }
            b"content_block_delta" => {
                let Some(b) = blocks.last_mut() else { continue };
                let Some(d) = e.get("delta") else { continue };
                match kind(d) {
                    b"text_delta" => b.text.extend_from_slice(str_of(d, "text")),
                    b"thinking_delta" => b.thinking.extend_from_slice(str_of(d, "thinking")),
                    b"signature_delta" => b.signature.extend_from_slice(str_of(d, "signature")),
                    b"input_json_delta" => b.input.extend_from_slice(str_of(d, "partial_json")),
                    _ => {}
                }
            }
            b"message_delta" => {
                if let Some(s) = e.get("delta").and_then(|d| d.get("stop_reason")).and_then(Json::as_str) {
                    stop = s.to_vec();
                }
            }
            b"error" => {
                let m = e.get("error").map(|x| str_of(x, "message")).unwrap_or(b"");
                return Err(format!("Claude API error: {}", lossy(m)));
            }
            _ => {}
        }
    }
    if stop.is_empty() {
        return Err(String::from("the reply from the Claude API ended early"));
    }

    let mut content = Vec::new();
    let mut calls = Vec::new();
    let mut raw = Vec::new();
    let mut whole = true;
    raw.push(b'[');
    for (i, b) in blocks.iter().enumerate() {
        if i > 0 {
            raw.push(b',');
        }
        match kind(&b.start) {
            b"text" => {
                content.extend_from_slice(&b.text);
                raw.extend_from_slice(b"{\"type\":\"text\",\"text\":");
                json::quote(&mut raw, &b.text);
                raw.push(b'}');
            }
            b"thinking" => {
                raw.extend_from_slice(b"{\"type\":\"thinking\",\"thinking\":");
                json::quote(&mut raw, &b.thinking);
                raw.extend_from_slice(b",\"signature\":");
                json::quote(&mut raw, &b.signature);
                raw.push(b'}');
            }
            b"tool_use" => {
                let input = if b.input.is_empty() { &b"{}"[..] } else { &b.input };
                // (streamed as it was written: it is checked here)
                let parsed = json::parse(input).filter(Json::is_object);
                whole &= parsed.is_some();
                raw.extend_from_slice(b"{\"type\":\"tool_use\",\"id\":");
                json::quote(&mut raw, str_of(&b.start, "id"));
                raw.extend_from_slice(b",\"name\":");
                json::quote(&mut raw, str_of(&b.start, "name"));
                raw.extend_from_slice(b",\"input\":");
                match &parsed {
                    Some(p) => json::write(&mut raw, p),
                    None => raw.extend_from_slice(b"{}"),
                }
                raw.push(b'}');
                calls.push(ToolCall {
                    id: str_of(&b.start, "id").to_vec(),
                    name: str_of(&b.start, "name").to_vec(),
                    args: input.to_vec(),
                });
            }
            _ => json::write(&mut raw, &b.start), // (redacted thinking, a fallback's mark)
        }
    }
    raw.push(b']');

    let reply = |content: Vec<u8>, calls, raw| Message { role: "assistant", content: Some(content), calls, tool_call_id: None, raw };
    Ok(match &stop[..] {
        b"refusal" => reply(b"(The model declined this request.)".to_vec(), Vec::new(), None),
        b"max_tokens" => {
            content.extend_from_slice(b"\n[The reply was cut off at the output limit.]");
            reply(content, Vec::new(), None) // a cut-off tool call must not run
        }
        _ if !whole => {
            content.extend_from_slice(b"\n[A tool call in the reply could not be read.]");
            reply(content, Vec::new(), None)
        }
        _ => reply(content, calls, Some(raw)),
    })
}

/// Asks Claude; gives its reply as a message of the conversation.
pub fn call(key: &[u8], body: &[u8], timeout_ms: u64) -> Result<Message, String> {
    if key.is_empty() {
        return Err(String::from("no API key: /apikey new (from a computer) or /set key sk-ant-... (from console.anthropic.com)"));
    }
    let ip = crate::dns::resolve(HOST)?;
    let mut headers = Vec::new();
    headers.extend_from_slice(b"x-api-key: ");
    headers.extend_from_slice(key);
    headers.extend_from_slice(b"\r\nanthropic-version: 2026-10-21\r\nanthropic-beta: server-side-fallback-2026-07-01\r\nAccept: text/event-stream\r\n");
    let (status, events) = http::post(Target::Tls { host: HOST, ip, port: 443 }, "/v1/messages", &headers, body, timeout_ms)
        .map_err(|e| format!("request to {HOST} failed while {}: {}", http::phase().text(), e.text()))?;
    if status != 200 {
        let detail = json::parse(&events)
            .and_then(|j| j.get("error").map(|e| str_of(e, "message").to_vec()))
            .unwrap_or_else(|| events[..events.len().min(300)].to_vec());
        let hint = match status {
            401 => " (is the key right? /apikey new or /set key)",
            429 => " (rate limited or out of credit)",
            _ => "",
        };
        return Err(format!("Claude API returned HTTP {status}: {}{hint}", lossy(&detail)));
    }
    reply(&events)
}

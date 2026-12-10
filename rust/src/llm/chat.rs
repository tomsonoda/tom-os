// SPDX-License-Identifier: GPL-2.0-only
//! OpenAI-style chat requests to the text Qwen4 reads, and its answer back
//! to a chat completion with tool calls. The text follows the chat template
//! inside the model file (thinking switched off: the phone is slow).

use crate::json::{self, Json};
use alloc::format;
use alloc::vec::Vec;

/// JSON as Python's json.dumps writes it (", " and ": "), which is what
/// the template's `tojson` gives.
pub fn dumps(out: &mut Vec<u8>, v: &Json) {
    match v {
        Json::Null => out.extend_from_slice(b"null"),
        Json::Bool(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
        Json::Num(n) => {
            if *n == (*n as i64) as f64 && n.abs() < 1e15 {
                out.extend_from_slice(format!("{}", *n as i64).as_bytes());
            } else {
                out.extend_from_slice(format!("{}", n).as_bytes());
            }
        }
        Json::Str(s) => json::quote(out, s),
        Json::Arr(a) => {
            out.push(b'[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.extend_from_slice(b", ");
                }
                dumps(out, x);
            }
            out.push(b']');
        }
        Json::Obj(o) => {
            out.push(b'{');
            for (i, (k, x)) in o.iter().enumerate() {
                if i > 0 {
                    out.extend_from_slice(b", ");
                }
                json::quote(out, k);
                out.extend_from_slice(b": ");
                dumps(out, x);
            }
            out.push(b'}');
        }
    }
}

fn trim(s: &[u8]) -> &[u8] {
    let a = s.iter().position(|c| !c.is_ascii_whitespace()).unwrap_or(s.len());
    let b = s.iter().rposition(|c| !c.is_ascii_whitespace()).map_or(a, |p| p + 1);
    &s[a..b]
}

const TOOLS_HEAD: &str = "# Tools\n\nYou may call one or more functions to assist with the user query.\n\nYou are provided with function signatures within <tools></tools> XML tags:\n<tools>\n";
const TOOLS_TAIL: &str = "</tools>\n\nIf you choose to call a function, use exactly this format:\n<tool_call>\n<function={function-name}>\n<parameter={parameter-name}>\n{parameter-value}\n</parameter>\n</function>\n</tool_call>";

/// The prompt for a chat request, up to the start of the answer.
pub fn render(req: &Json) -> Vec<u8> {
    let mut p = Vec::with_capacity(16 * 1024);
    // how much the model thinks before it answers: "reasoning_effort" of
    // the request (off, low, high, xhigh), off if it says nothing
    let effort = match req.get("reasoning_effort").and_then(Json::as_str) {
        Some(e) if matches!(e, b"low" | b"high" | b"xhigh") => e,
        _ => b"off",
    };
    p.extend_from_slice(b"<|im_start|>system\nReasoning effort is set to ");
    p.extend_from_slice(effort);
    p.push(b'.');
    let tools = req.get("tools").map_or(&[][..], Json::items);
    if !tools.is_empty() {
        p.extend_from_slice(b"\n\n");
        p.extend_from_slice(TOOLS_HEAD.as_bytes());
        for t in tools {
            dumps(&mut p, t);
            p.push(b'\n');
        }
        p.extend_from_slice(TOOLS_TAIL.as_bytes());
    }
    p.extend_from_slice(b"<|im_end|>\n");
    for m in req.get("messages").map_or(&[][..], Json::items) {
        let role = m.get("role").and_then(Json::as_str).unwrap_or(b"user");
        let role: &[u8] = if role == b"developer" { b"system" } else { role };
        let content = m.get("content").and_then(Json::as_str).unwrap_or(b"");
        match role {
            b"assistant" => {
                p.extend_from_slice(b"<|im_start|>assistant\n<think></think>");
                p.extend_from_slice(trim(content));
                for c in m.get("tool_calls").map_or(&[][..], Json::items) {
                    let f = c.get("function");
                    let name = f.and_then(|f| f.get("name")).and_then(Json::as_str).unwrap_or(b"");
                    p.extend_from_slice(b"<tool_call>\n<function=");
                    p.extend_from_slice(name);
                    p.extend_from_slice(b">\n");
                    let args = f.and_then(|f| f.get("arguments"));
                    let parsed = args.and_then(Json::as_str).and_then(json::parse);
                    let args = parsed.as_ref().or(args.filter(|a| a.is_object()));
                    if let Some(Json::Obj(o)) = args {
                        for (k, v) in o {
                            p.extend_from_slice(b"<parameter=");
                            p.extend_from_slice(k);
                            p.extend_from_slice(b">\n");
                            match v {
                                Json::Str(s) => p.extend_from_slice(s),
                                v => dumps(&mut p, v),
                            }
                            p.extend_from_slice(b"\n</parameter>\n");
                        }
                    }
                    p.extend_from_slice(b"</function>\n</tool_call>");
                }
                p.extend_from_slice(b"<|im_end|>\n");
            }
            b"tool" => {
                p.extend_from_slice(b"<|im_start|>tool\n");
                p.extend_from_slice(content);
                p.extend_from_slice(b"\n<|im_end|>\n");
            }
            _ => {
                p.extend_from_slice(b"<|im_start|>");
                p.extend_from_slice(role);
                p.push(b'\n');
                p.extend_from_slice(content);
                p.extend_from_slice(b"<|im_end|>\n");
            }
        }
    }
    p.extend_from_slice(b"<|im_start|>assistant\n<think>");
    if effort == b"off" {
        p.extend_from_slice(b"</think>");
    }
    p
}

fn find(h: &[u8], n: &[u8], from: usize) -> Option<usize> {
    if from > h.len() {
        return None;
    }
    h[from..].windows(n.len()).position(|w| w == n).map(|p| p + from)
}

/// The declared type of a parameter of a tool, if the request says.
fn param_type<'a>(tools: &'a [Json], name: &[u8], param: &[u8]) -> Option<&'a [u8]> {
    let t = tools.iter().find(|t| t.get("function").and_then(|f| f.get("name")).and_then(Json::as_str) == Some(name))?;
    t.get("function")?.get("parameters")?.get("properties")?.get(core::str::from_utf8(param).ok()?)?.get("type")?.as_str()
}

/// The model's answer (without the end token) as a chat completion body.
/// `cut`: the answer did not end by itself, it was as long as one may be;
/// if that left its last call of a tool unfinished (or it calls none), the
/// reason for finishing is "length".
pub fn reply(text: &[u8], req: &Json, cut: bool) -> Vec<u8> {
    let tools = req.get("tools").map_or(&[][..], Json::items);
    let first = find(text, b"<tool_call>", 0).unwrap_or(text.len());
    let mut content = trim(&text[..first]);
    // a thought the model wrote anyway is not part of the answer
    if let Some(e) = find(content, b"</think>", 0) {
        content = trim(&content[e + 8..]);
    }
    let mut calls: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    // whether the last call was written to its end
    let mut whole = false;
    let mut at = first;
    while let Some(s) = find(text, b"<function=", at) {
        let Some(ne) = find(text, b">", s) else { break };
        let name = trim(&text[s + 10..ne]).to_vec();
        let end = find(text, b"</function>", ne).unwrap_or(text.len());
        whole = end < text.len();
        let mut args = Vec::from(&b"{"[..]);
        let mut pa = ne;
        let mut n = 0;
        while let Some(ps) = find(text, b"<parameter=", pa) {
            if ps >= end {
                break;
            }
            let Some(pe) = find(text, b">", ps) else { break };
            let key = trim(&text[ps + 11..pe]);
            let vend = find(text, b"</parameter>", pe).unwrap_or(end);
            let mut v = &text[pe + 1..vend];
            // the template puts the value between two newlines
            if v.first() == Some(&b'\n') {
                v = &v[1..];
            }
            if v.last() == Some(&b'\n') {
                v = &v[..v.len() - 1];
            }
            if n > 0 {
                args.push(b',');
            }
            json::quote(&mut args, key);
            args.push(b':');
            let as_string = param_type(tools, &name, key).is_none_or(|t| t == b"string");
            match (as_string, json::parse(v)) {
                (false, Some(j)) => dumps(&mut args, &j),
                _ => json::quote(&mut args, v),
            }
            n += 1;
            pa = vend + 12;
        }
        args.push(b'}');
        // some models write the arguments as JSON instead
        if n == 0 {
            if let Some(j) = json::parse(trim(&text[ne + 1..end])).filter(|j| j.is_object()) {
                args.clear();
                dumps(&mut args, &j);
            }
        }
        calls.push((name, args));
        at = end;
    }
    let mut b = Vec::from(&b"{\"object\":\"chat.completion\",\"choices\":[{\"index\":0,\"finish_reason\":"[..]);
    b.extend_from_slice(if cut && !whole {
        b"\"length\""
    } else if calls.is_empty() {
        b"\"stop\""
    } else {
        b"\"tool_calls\""
    });
    b.extend_from_slice(b",\"message\":{\"role\":\"assistant\",\"content\":");
    json::quote(&mut b, content);
    if !calls.is_empty() {
        b.extend_from_slice(b",\"tool_calls\":[");
        for (i, (name, args)) in calls.iter().enumerate() {
            if i > 0 {
                b.push(b',');
            }
            b.push(b'{');
            json::field(&mut b, "id", format!("call_{}", i).as_bytes());
            b.extend_from_slice(b",\"type\":\"function\",\"function\":{");
            json::field(&mut b, "name", name);
            b.push(b',');
            json::field(&mut b, "arguments", args);
            b.extend_from_slice(b"}}");
        }
        b.push(b']');
    }
    b.extend_from_slice(b"}}]}");
    b
}

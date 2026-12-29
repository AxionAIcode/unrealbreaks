//! The two wire formats every API-key provider speaks: Chat Completions and Anthropic Messages.
use crate::{config::{efforts, Connection, Kind, Model, EFFORTS}, tools::Spec};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::{io::{BufRead, BufReader}, sync::{mpsc, Arc, OnceLock}, time::Duration};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct File { pub name: String, pub mime: String, /** text, or base64 for an image */ pub data: String }

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Call { pub id: String, pub name: String, pub args: Value }

/// One message, kept in a form any provider can be sent. `raw` is the reply exactly as `by` wrote it: its own
/// thinking and signatures have to go back unchanged, and mean nothing to any other model.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "lowercase")]
pub enum Msg {
    User { text: String, #[serde(default)] files: Vec<File> },
    Assistant { text: String, #[serde(default)] calls: Vec<Call>, #[serde(default)] raw: Option<Value>, #[serde(default)] by: String },
    Tool { id: String, name: String, out: String, ok: bool },
}

pub enum Delta<'a> { Text(&'a str), Think(&'a str), /** a tool call being written: name and size so far */ Draft(&'a str, usize) }

#[derive(Default, Debug)]
pub struct Reply { pub text: String, pub calls: Vec<Call>, pub raw: Option<Value>, pub cut_off: bool, pub refused: bool, /** the provider didn't take the effort, so it was left out */ pub no_effort: bool, pub input: u64, pub output: u64 }

const DROPPED: &str = "The connection dropped";
#[derive(Debug, Clone)]
pub struct Error { pub status: u16, pub msg: String, pub retry_after: Option<u64> }
impl Error {
    fn net(msg: impl Into<String>) -> Self { Error { status: 0, msg: msg.into(), retry_after: None } }
    pub fn too_long(&self) -> bool {
        let m = self.msg.to_lowercase();
        matches!(self.status, 400 | 413 | 422 | 500) && ["context length", "context_length", "context size", "context window", "too long", "too many tokens", "maximum context", "exceeds the available"].iter().any(|s| m.contains(s))
    }
    pub fn busy(&self) -> bool { matches!(self.status, 408 | 429 | 500 | 502 | 503 | 504 | 529) && !self.too_long() }
    pub fn explain(&self, c: &Connection) -> String {
        let local = is_local(&c.base_url);
        let lead = match self.status {
            0 if self.msg.starts_with(DROPPED) => format!("{} stopped partway through.", c.name),
            0 if local => format!("Couldn't reach {} at {}. Is it running?", c.name, c.base_url),
            0 => format!("Couldn't reach {}.", c.name),
            401 | 403 => format!("{} didn't accept the API key.", c.name),
            402 => format!("{} says this account is out of credit.", c.name),
            404 => format!("{} doesn't know this model or address.", c.name),
            429 => format!("{} says you've hit a rate limit or run out of quota.", c.name),
            500.. => format!("{} is having trouble right now.", c.name),
            _ => format!("{} refused the request.", c.name),
        };
        if self.msg.is_empty() { lead } else { format!("{lead}\n{}", self.msg) }
    }
}

pub fn host(url: &str) -> &str {
    let h = url.split("://").nth(1).unwrap_or(url).split('/').next().unwrap_or("");
    let h = h.rsplit('@').next().unwrap_or(h);
    if let Some(v6) = h.strip_prefix('[') { return v6.split(']').next().unwrap_or(""); }
    h.split(':').next().unwrap_or("")
}
/// This computer or the home network, where plain http is normal.
pub fn is_local(url: &str) -> bool {
    let h = host(url);
    if h == "localhost" || h.ends_with(".localhost") || h.ends_with(".local") { return true; }
    match h.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(a)) => a.is_loopback() || a.is_private(),
        Ok(std::net::IpAddr::V6(a)) => a.is_loopback(),
        _ => false,
    }
}

/// Accept what people paste: a bare host, a trailing slash, or the full endpoint.
pub fn clean_url(kind: Kind, url: &str) -> Result<String, String> {
    let mut u = url.trim().trim_end_matches('/').to_string();
    if u.is_empty() { return Err("Enter the base URL.".into()); }
    if !u.contains("://") { u = format!("{}://{u}", if is_local(&u) { "http" } else { "https" }); }
    if !(u.starts_with("https://") || u.starts_with("http://")) || host(&u).is_empty() { return Err("The base URL should start with https://".into()); }
    if u.starts_with("http://") && !is_local(&u) { return Err("This address isn't encrypted, so your key could be read on the way. Use https://".into()); }
    for end in ["/chat/completions", "/messages", "/models"] { if let Some(s) = u.strip_suffix(end) { u = s.into(); } }
    if kind == Kind::Anthropic { if let Some(s) = u.strip_suffix("/v1") { u = s.into(); } }
    // a bare host needs /v1; DeepSeek is the known exception and accepts both
    else if u.split("://").nth(1).is_some_and(|r| !r.contains('/')) { u += "/v1"; }
    Ok(u)
}

pub(crate) fn agent() -> &'static ureq::Agent {
    static A: OnceLock<ureq::Agent> = OnceLock::new();
    A.get_or_init(|| {
        let mut b = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(15))
            .timeout_read(Duration::from_secs(600)) // a local model can take minutes to read a long prompt
            .redirects(0) // a redirect would carry the key to another address
            .try_proxy_from_env(true).user_agent(concat!("UnrealBreaks/", env!("CARGO_PKG_VERSION")));
        if let Ok(t) = native_tls::TlsConnector::new() { b = b.tls_connector(Arc::new(t)); }
        b.build()
    })
}

fn first_party(c: &Connection) -> bool { host(&c.base_url) == "api.anthropic.com" }

fn headers(mut r: ureq::Request, c: &Connection, key: Option<&str>) -> ureq::Request {
    if c.kind == Kind::Anthropic {
        r = r.set("anthropic-version", if first_party(c) { "2026-10-21" } else { "2023-06-01" });
        if let Some(k) = key {
            r = r.set("x-api-key", k);
            if !first_party(c) { r = r.set("authorization", &format!("Bearer {k}")); }
        }
    } else if let Some(k) = key { r = r.set("authorization", &format!("Bearer {k}")); }
    r
}

fn message(body: &str) -> String {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let v = if v.is_array() { v[0].clone() } else { v };
    let m = [&v["error"]["message"], &v["error"], &v["message"], &v["detail"]].into_iter().find_map(|x| x.as_str().map(String::from));
    let m = m.unwrap_or_else(|| if body.trim_start().starts_with('<') { String::new() } else { body.trim().into() });
    // OpenRouter puts the real reason one level down
    let more = v["error"]["metadata"]["raw"].as_str().unwrap_or("");
    crate::tools::clip(&if more.is_empty() { m } else { format!("{m}: {more}") }, 600)
}

fn finish(r: Result<ureq::Response, ureq::Error>) -> Result<ureq::Response, Error> {
    match r {
        Ok(r) if r.status() < 300 => Ok(r),
        Ok(r) => Err(Error { status: 404, msg: format!("The address redirects to {}. Use that as the base URL.", r.header("location").unwrap_or("somewhere else")), retry_after: None }),
        Err(ureq::Error::Status(status, r)) => {
            let retry_after = r.header("retry-after").and_then(|v| v.parse().ok());
            Err(Error { status, msg: message(&r.into_string().unwrap_or_default()), retry_after })
        }
        Err(ureq::Error::Transport(t)) => Err(Error::net(t.message().unwrap_or("The connection failed."))),
    }
}

fn get(c: &Connection, key: Option<&str>, url: &str) -> Result<Value, Error> {
    let r = finish(headers(agent().get(url).timeout(Duration::from_secs(20)), c, key).call())?;
    let mut s = String::new();
    std::io::Read::read_to_string(&mut std::io::Read::take(r.into_reader(), 50_000_000), &mut s).map_err(|e| Error::net(e.to_string()))?;
    serde_json::from_str(&s).map_err(|_| Error { status: 404, msg: "The address answered, but not like an AI provider.".into(), retry_after: None })
}

/// Check a connection by listing its models. `Ok(vec![])`: it works, but has no list.
pub fn models(c: &Connection, key: Option<&str>) -> Result<Vec<Model>, Error> {
    // OpenRouter lists models for anyone, so check the key on its own
    if host(&c.base_url) == "openrouter.ai" { get(c, key, &format!("{}/key", c.base_url))?; }
    let url = if c.kind == Kind::Anthropic { format!("{}/v1/models?limit=1000", c.base_url) } else { format!("{}/models", c.base_url) };
    let v = match get(c, key, &url) { Err(e) if matches!(e.status, 404 | 405 | 501) => return Ok(vec![]), r => r? };
    let list = v["data"].as_array().or(v["models"].as_array()).or(v.as_array()).cloned().unwrap_or_default();
    Ok(list.iter().filter_map(|m| {
        let id = m["id"].as_str().or(m["name"].as_str())?;
        let id = id.strip_prefix("models/").unwrap_or(id); // Gemini
        let ctx = [&m["max_input_tokens"], &m["context_length"], &m["context_window"], &m["max_context_length"], &m["meta"]["n_ctx"]];
        Some(Model {
            id: id.into(),
            name: m["display_name"].as_str().or(m["name"].as_str()).filter(|n| !n.starts_with("models/")).unwrap_or(id).into(),
            context: ctx.iter().find_map(|x| x.as_u64()).filter(|n| *n > 0),
            max_out: m["max_tokens"].as_u64(),
            adaptive: m["capabilities"]["thinking"]["types"]["adaptive"]["supported"] == true,
            // Anthropic and OpenRouter say which levels each model has; others at most whether there are any
            efforts: m["capabilities"]["effort"].as_object().map(|e| efforts(e.iter().filter(|(_, x)| e.get("supported") != Some(&json!(false)) && x["supported"] == true).map(|(l, _)| l.as_str())))
                .or_else(|| m["reasoning"].as_object().map(|r| match r.get("supported_efforts") {
                    Some(Value::Array(a)) => efforts(a.iter().filter_map(|l| l.as_str())),
                    Some(_) => efforts(EFFORTS.into_iter()), // null: it takes every level
                    None => vec![],
                }))
                .or_else(|| m["supported_parameters"].as_array().filter(|p| !p.iter().any(|x| x == "reasoning" || x == "reasoning_effort")).map(|_| vec![])),
        })
    }).collect())
}

fn user_text(text: &str, files: &[File]) -> String {
    let mut t = String::new();
    for f in files.iter().filter(|f| !f.mime.starts_with("image/")) { t += &format!("<file name=\"{}\">\n{}\n</file>\n\n", f.name, f.data); }
    t + text
}

fn openai_body(model: &Model, system: &str, msgs: &[Msg], tools: &[Spec], effort: &str, by: &str) -> Value {
    let mut out = vec![json!({"role": "system", "content": system})];
    for m in msgs {
        match m {
            Msg::User { text, files } => {
                let t = user_text(text, files);
                let imgs: Vec<_> = files.iter().filter(|f| f.mime.starts_with("image/")).map(|f| json!({"type": "image_url", "image_url": {"url": format!("data:{};base64,{}", f.mime, f.data)}})).collect();
                // two user messages in a row (after a failed turn) break some local models' templates
                if let (true, Some(last)) = (imgs.is_empty(), out.last_mut().filter(|l| l["role"] == "user" && l["content"].is_string())) {
                    last["content"] = json!(format!("{}\n\n{t}", last["content"].as_str().unwrap()));
                } else if imgs.is_empty() { out.push(json!({"role": "user", "content": t})) }
                else { let mut c = vec![json!({"type": "text", "text": t})]; c.extend(imgs); out.push(json!({"role": "user", "content": c})) }
            }
            Msg::Assistant { raw: Some(r), by: b, .. } if b == by => out.push(r.clone()),
            Msg::Assistant { text, calls, .. } => {
                if text.is_empty() && calls.is_empty() { continue }
                let mut o = json!({"role": "assistant", "content": text});
                if !calls.is_empty() {
                    o["tool_calls"] = calls.iter().map(|c| json!({"id": c.id, "type": "function", "function": {"name": c.name, "arguments": if c.args.is_object() { c.args.to_string() } else { "{}".into() }}})).collect();
                }
                out.push(o)
            }
            Msg::Tool { id, out: o, .. } => out.push(json!({"role": "tool", "tool_call_id": id, "content": o})),
        }
    }
    let mut b = json!({"model": model.id, "messages": out, "stream": true, "stream_options": {"include_usage": true}});
    if !tools.is_empty() { b["tools"] = tools.iter().map(|(n, d, s)| json!({"type": "function", "function": {"name": n, "description": d, "parameters": s}})).collect(); }
    if !effort.is_empty() { b["reasoning_effort"] = json!(effort); }
    b
}

fn anthropic_body(c: &Connection, model: &Model, system: &str, msgs: &[Msg], tools: &[Spec], effort: &str, by: &str) -> Value {
    let mut out: Vec<(&str, Vec<Value>)> = vec![];
    for m in msgs {
        let (role, blocks) = match m {
            Msg::User { text, files } => {
                let mut b: Vec<_> = files.iter().filter(|f| f.mime.starts_with("image/")).map(|f| json!({"type": "image", "source": {"type": "base64", "media_type": f.mime, "data": f.data}})).collect();
                b.push(json!({"type": "text", "text": user_text(text, files)}));
                ("user", b)
            }
            Msg::Assistant { raw: Some(r), by: b, .. } if b == by => ("assistant", r.as_array().cloned().unwrap_or_default()),
            Msg::Assistant { text, calls, .. } => {
                let mut b = vec![];
                if !text.trim().is_empty() { b.push(json!({"type": "text", "text": text})) }
                b.extend(calls.iter().map(|c| json!({"type": "tool_use", "id": c.id, "name": c.name, "input": if c.args.is_object() { c.args.clone() } else { json!({}) }})));
                ("assistant", b)
            }
            Msg::Tool { id, out: o, ok, .. } => ("user", vec![json!({"type": "tool_result", "tool_use_id": id, "content": o, "is_error": !ok})]),
        };
        if blocks.is_empty() { continue }
        match out.last_mut() { Some((r, b)) if *r == role => b.extend(blocks), _ => out.push((role, blocks)) }
    }
    let own = first_party(c);
    let mut b = json!({"model": model.id, "max_tokens": model.max_out.unwrap_or(if own { 64_000 } else { 16_000 }), "system": system, "stream": true,
        "messages": out.into_iter().map(|(r, b)| json!({"role": r, "content": b})).collect::<Vec<_>>()});
    if own { b["cache_control"] = json!({"type": "ephemeral"}); }
    if own && model.adaptive { b["thinking"] = json!({"type": "adaptive", "display": "summarized"}); }
    if !effort.is_empty() { b["output_config"] = json!({"effort": effort}); }
    if !tools.is_empty() {
        b["tools"] = tools.iter().map(|(n, d, s)| {
            let mut t = json!({"name": n, "description": d, "input_schema": s});
            if own { t["eager_input_streaming"] = json!(true); }
            t
        }).collect();
    }
    b
}

/// Send the conversation and stream the reply. `stopped` is checked many times a second, even while the server is silent.
#[allow(clippy::too_many_arguments)]
pub fn stream(c: &Connection, key: Option<&str>, model: &Model, system: &str, msgs: &[Msg], tools: &[Spec], effort: &str,
    stopped: &dyn Fn() -> bool, on: &mut dyn FnMut(Delta)) -> Result<Reply, Error> {
    let by = format!("{}|{}", c.id, model.id);
    let anth = c.kind == Kind::Anthropic;
    let url = if anth { format!("{}/v1/messages", c.base_url) } else { format!("{}/chat/completions", c.base_url) };
    let build = |by: &str| if anth { anthropic_body(c, model, system, msgs, tools, effort, by) } else { openai_body(model, system, msgs, tools, effort, by) };
    let mut body = build(&by);
    let (mut plain, mut no_effort) = (false, false);
    loop {
        let (tx, rx) = mpsc::channel::<Result<String, Error>>();
        let req = headers(agent().post(&url).set("content-type", "application/json").set("accept", "text/event-stream"), c, key);
        let text = body.to_string();
        // its own thread, so Stop works while the server is still thinking; it ends when nobody is listening any more
        std::thread::spawn(move || match finish(req.send_string(&text)) {
            Err(e) => { let _ = tx.send(Err(e)); }
            Ok(r) => for l in BufReader::new(r.into_reader()).lines() {
                let l = l.map_err(|e| Error::net(format!("{DROPPED}: {e}")));
                let bad = l.is_err();
                if tx.send(l).is_err() || bad { break }
            },
        });
        let mut p = Parser::new(anth);
        let res = loop {
            if stopped() { break Ok(()) }
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(Ok(l)) => if let Some(d) = l.strip_prefix("data:") {
                    let d = d.trim();
                    if d == "[DONE]" { p.done = true; continue }
                    if let Ok(v) = serde_json::from_str::<Value>(d) { if let Err(e) = p.feed(&v, on) { break Err(e) } }
                },
                Ok(Err(e)) => break Err(e),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) if p.done => break Ok(()),
                Err(_) => break Err(Error::net("The connection closed before the reply was finished.")),
            }
        };
        match res {
            Ok(()) => { let mut r = p.end(&by); r.no_effort = no_effort; if stopped() { r.calls.clear(); r.raw = None; } return Ok(r) }
            // some providers refuse options they don't know: drop the one they name and try again
            Err(e) if matches!(e.status, 400 | 404 | 422) && !e.too_long() => {
                let m = e.msg.to_lowercase();
                let named = [("stream_options", "stream_options"), ("reasoning_effort", "reasoning_effort"), ("reasoning effort", "reasoning_effort"), ("effort", "output_config"),
                    ("cache_control", "cache_control"), ("adaptive", "thinking"), ("support tool", "tools"), ("tool use", "tools"), ("tool calling", "tools"), ("function calling", "tools")];
                if let Some((_, k)) = named.iter().find(|(s, k)| m.contains(s) && !body[*k].is_null()) {
                    no_effort |= matches!(*k, "reasoning_effort" | "output_config");
                    body.as_object_mut().unwrap().remove(*k);
                    continue;
                }
                // earlier thinking that no longer fits, for example after the key was changed to another account
                if !plain && m.contains("thinking") { plain = true; body = build(""); continue }
                return Err(e);
            }
            Err(e) => return Err(e),
        }
    }
}

struct Parser { anth: bool, done: bool, r: Reply, blocks: Vec<Value>, args: Vec<String>, think: Option<(&'static str, String)>, tag: Tag }
#[derive(PartialEq)]
enum Tag { Start(String), Inside(String), Off }

impl Parser {
    fn new(anth: bool) -> Self { Parser { anth, done: false, r: Reply::default(), blocks: vec![], args: vec![], think: None, tag: Tag::Start(String::new()) } }

    fn feed(&mut self, v: &Value, on: &mut dyn FnMut(Delta)) -> Result<(), Error> {
        if !v["error"].is_null() {
            let status = if v["error"]["type"] == "overloaded_error" { 529 } else { v["error"]["code"].as_u64().unwrap_or(400) as u16 };
            return Err(Error { status, msg: message(&v.to_string()), retry_after: None });
        }
        if self.anth { self.anthropic(v, on) } else { self.openai(v, on) }
        Ok(())
    }

    fn text(&mut self, s: &str, on: &mut dyn FnMut(Delta)) { if !s.is_empty() { self.r.text += s; on(Delta::Text(s)) } }

    /// Some local models write their thinking into the reply between <think> tags.
    fn tagged(&mut self, s: &str, on: &mut dyn FnMut(Delta)) {
        match std::mem::replace(&mut self.tag, Tag::Off) {
            Tag::Off => self.text(s, on),
            Tag::Start(b) => {
                let b = b + s;
                let t = b.trim_start();
                if let Some(rest) = t.strip_prefix("<think>") { self.tag = Tag::Inside(String::new()); let rest = rest.to_string(); self.tagged(&rest, on) }
                else if "<think>".starts_with(t) { self.tag = Tag::Start(b) }
                else { self.text(&b, on) }
            }
            Tag::Inside(b) => {
                let b = b + s;
                if let Some((a, rest)) = b.split_once("</think>") { on(Delta::Think(a)); let rest = rest.trim_start().to_string(); self.text(&rest, on) }
                else {
                    // hold back what could be the start of the closing tag
                    let keep = (1..9).rev().find(|n| b.ends_with(&"</think>"[..(*n).min(8)])).unwrap_or(0).min(8);
                    let (a, z) = b.split_at(b.len() - keep);
                    if !a.is_empty() { on(Delta::Think(a)) }
                    self.tag = Tag::Inside(z.into());
                }
            }
        }
    }

    fn openai(&mut self, v: &Value, on: &mut dyn FnMut(Delta)) {
        let u = &v["usage"];
        if let Some(n) = u["prompt_tokens"].as_u64() { self.r.input = n; self.r.output = u["completion_tokens"].as_u64().unwrap_or(0); }
        let ch = &v["choices"][0];
        let d = &ch["delta"];
        for k in ["reasoning_content", "reasoning"] {
            if let Some(s) = d[k].as_str().filter(|s| !s.is_empty()) {
                self.think.get_or_insert((if k == "reasoning" { "reasoning" } else { "reasoning_content" }, String::new())).1 += s;
                on(Delta::Think(s));
                break;
            }
        }
        if let Some(s) = d["content"].as_str() { self.tagged(s, on) }
        for t in d["tool_calls"].as_array().into_iter().flatten() {
            let same = |b: &Value| t["id"].as_str().is_none_or(|id| id.is_empty() || b["id"] == id);
            // some servers leave out the index or repeat 0 for every call
            let i = match t["index"].as_u64() {
                Some(i) if (i as usize) < self.blocks.len() && !same(&self.blocks[i as usize]) => self.blocks.len(),
                Some(i) => (i as usize).min(self.blocks.len()),
                None if !self.blocks.is_empty() && same(self.blocks.last().unwrap()) => self.blocks.len() - 1,
                None => self.blocks.len(),
            };
            if i == self.blocks.len() { self.blocks.push(json!({"id": "", "type": "function", "function": {"name": "", "arguments": ""}})); self.args.push(String::new()); }
            let b = self.blocks[i].as_object_mut().unwrap();
            // keep fields we don't know: Gemini needs its signature back
            for (k, x) in t.as_object().into_iter().flatten() { if !matches!(k.as_str(), "index" | "function" | "type") && !x.is_null() && x != "" { b.insert(k.clone(), x.clone()); } }
            if let Some(n) = t["function"]["name"].as_str().filter(|n| !n.is_empty()) { b["function"]["name"] = json!(n); }
            match &t["function"]["arguments"] { Value::String(s) => self.args[i] += s, Value::Null => {} o => self.args[i] += &o.to_string() }
            on(Delta::Draft(self.blocks[i]["function"]["name"].as_str().unwrap_or(""), self.args[i].len()));
        }
        match ch["finish_reason"].as_str() {
            Some("length") => { self.r.cut_off = true; self.done = true }
            Some("content_filter") => { self.r.refused = true; self.done = true }
            Some(_) => self.done = true,
            None => {}
        }
    }

    fn anthropic(&mut self, v: &Value, on: &mut dyn FnMut(Delta)) {
        let i = v["index"].as_u64().unwrap_or(0) as usize;
        let count = |u: &Value| ["input_tokens", "cache_read_input_tokens", "cache_creation_input_tokens"].iter().filter_map(|k| u[*k].as_u64()).sum::<u64>();
        match v["type"].as_str().unwrap_or("") {
            "message_start" => self.r.input = count(&v["message"]["usage"]),
            "content_block_start" => {
                while self.blocks.len() <= i { self.blocks.push(Value::Null); self.args.push(String::new()); }
                self.blocks[i] = v["content_block"].clone();
                if let Some(s) = v["content_block"]["text"].as_str() { self.text(s, on) }
                if v["content_block"]["type"] == "tool_use" { on(Delta::Draft(v["content_block"]["name"].as_str().unwrap_or(""), 0)) }
            }
            "content_block_delta" if i < self.blocks.len() => {
                let d = &v["delta"];
                let mut add = |k: &str| { let s = d[k].as_str().unwrap_or(""); let old = self.blocks[i][k].as_str().unwrap_or(""); self.blocks[i][k] = json!(format!("{old}{s}")); };
                match d["type"].as_str().unwrap_or("") {
                    "text_delta" => { add("text"); self.text(d["text"].as_str().unwrap_or(""), on) }
                    "thinking_delta" => { add("thinking"); on(Delta::Think(d["thinking"].as_str().unwrap_or(""))) }
                    "signature_delta" => add("signature"),
                    "input_json_delta" => { self.args[i] += d["partial_json"].as_str().unwrap_or(""); on(Delta::Draft(self.blocks[i]["name"].as_str().unwrap_or(""), self.args[i].len())) }
                    _ => {}
                }
            }
            "message_delta" => {
                if let Some(n) = v["usage"]["output_tokens"].as_u64() { self.r.output = n }
                if count(&v["usage"]) > 0 { self.r.input = count(&v["usage"]) }
                match v["delta"]["stop_reason"].as_str() { Some("max_tokens" | "model_context_window_exceeded") => self.r.cut_off = true, Some("refusal") => self.r.refused = true, _ => {} }
            }
            "message_stop" => self.done = true,
            _ => {}
        }
    }

    fn end(mut self, by: &str) -> Reply {
        if let Tag::Start(b) = &self.tag { self.r.text += b.trim(); }
        let parse = |s: &str| if s.trim().is_empty() { json!({}) } else { serde_json::from_str(s).unwrap_or(Value::Null) };
        if self.anth {
            for (b, a) in self.blocks.iter_mut().zip(&self.args) {
                if b["type"] != "tool_use" { continue }
                let args = if a.is_empty() { b["input"].clone() } else { parse(a) };
                b["input"] = if args.is_object() { args.clone() } else { json!({}) };
                self.r.calls.push(Call { id: b["id"].as_str().unwrap_or("").into(), name: b["name"].as_str().unwrap_or("").into(), args });
            }
            self.blocks.retain(|b| !b.is_null() && !(b["type"] == "text" && b["text"].as_str().unwrap_or("").is_empty()));
            if !self.blocks.is_empty() { self.r.raw = Some(Value::Array(self.blocks)); }
        } else {
            for (i, (b, a)) in self.blocks.iter_mut().zip(&self.args).enumerate() {
                if b["id"] == "" { b["id"] = json!(format!("call_{}_{i}", by.len() + self.r.input as usize)); }
                let args = parse(a);
                b["function"]["arguments"] = json!(if args.is_object() { a.as_str() } else { "{}" });
                self.r.calls.push(Call { id: b["id"].as_str().unwrap().into(), name: b["function"]["name"].as_str().unwrap_or("").into(), args });
            }
            if !self.blocks.is_empty() {
                let mut m = Map::new();
                m.insert("role".into(), json!("assistant"));
                m.insert("content".into(), json!(self.r.text));
                if let Some((k, t)) = &self.think { m.insert((*k).into(), json!(t)); }
                m.insert("tool_calls".into(), Value::Array(self.blocks));
                self.r.raw = Some(Value::Object(m));
            }
        }
        self.r
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn conn(kind: Kind, url: &str) -> Connection { Connection { id: "c".into(), name: "C".into(), kind, base_url: url.into(), models: vec![] } }
    fn play(anth: bool, evs: &[Value]) -> (Reply, String, String) {
        let (mut p, mut text, mut think) = (Parser::new(anth), String::new(), String::new());
        for e in evs { p.feed(e, &mut |d| match d { Delta::Text(s) => text += s, Delta::Think(s) => think += s, _ => {} }).unwrap(); }
        assert!(p.done);
        (p.end("c|m"), text, think)
    }
    fn say(s: &str) -> Value { json!({"choices": [{"delta": {"content": s}}]}) }

    #[test]
    fn each_model_gets_the_efforts_its_provider_lists() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || {
            let mut c = l.accept().unwrap().0;
            let _ = std::io::Read::read(&mut c, &mut [0; 4096]);
            let b = json!({"data": [
                {"id": "claude", "capabilities": {"effort": {"supported": true, "max": {"supported": true}, "low": {"supported": true}, "xhigh": {"supported": false}}}},
                {"id": "router", "reasoning": {"supported_efforts": ["ultra", "high", "none"]}, "supported_parameters": ["reasoning"]},
                {"id": "any", "reasoning": {"supported_efforts": null}},
                {"id": "fixed", "reasoning": {"mandatory": true}, "supported_parameters": ["reasoning"]},
                {"id": "without", "supported_parameters": ["tools"]},
                {"id": "unknown"}]}).to_string();
            let _ = std::io::Write::write_all(&mut c, format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{b}", b.len()).as_bytes());
        });
        let got: Vec<_> = models(&conn(Kind::Openai, &url), None).unwrap_or_else(|_| panic!("no list")).into_iter().map(|m| m.efforts.map(|e| e.join(" "))).collect();
        assert_eq!(got, ["low max", "none high ultra", "low medium high xhigh max", "", ""].map(|s| Some(s.to_string())).into_iter().chain([None]).collect::<Vec<_>>());
    }

    #[test]
    fn openai_tool_calls_keep_unknown_fields_and_reasoning() {
        let (r, _, think) = play(false, &[
            json!({"choices": [{"delta": {"reasoning_content": "hm"}}]}),
            json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "a", "extra_content": {"google": {"thought_signature": "S"}}, "function": {"name": "read_file", "arguments": "{\"pa"}}]}}]}),
            json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "function": {"arguments": "th\":\"x\"}"}}, {"index": 1, "id": "b", "function": {"name": "list_files", "arguments": ""}}]}}]}),
            json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
            json!({"choices": [], "usage": {"prompt_tokens": 7, "completion_tokens": 3}}),
        ]);
        assert_eq!(think, "hm");
        assert_eq!((r.calls.len(), r.calls[0].args["path"].as_str(), r.input, r.output), (2, Some("x"), 7, 3));
        let raw = r.raw.unwrap();
        assert_eq!(raw["tool_calls"][0]["extra_content"]["google"]["thought_signature"], "S");
        assert_eq!(raw["reasoning_content"], "hm");
    }
    #[test]
    fn two_calls_that_both_claim_index_zero_stay_separate() {
        let t = |id: &str| json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": id, "function": {"name": "list_files", "arguments": "{}"}}]}}]});
        let (r, ..) = play(false, &[t("a"), t("b"), json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})]);
        assert_eq!(r.calls.len(), 2);
    }
    #[test]
    fn think_tags_split_across_chunks() {
        let end = json!({"choices": [{"delta": {}, "finish_reason": "stop"}]});
        let (r, text, think) = play(false, &[say("<th"), say("ink>a <b"), say("</thi"), say("nk>\n\nhel"), say("lo"), end.clone()]);
        assert_eq!((think.as_str(), text.as_str(), r.text.as_str()), ("a <b", "hello", "hello"));
        let (r, ..) = play(false, &[say("<"), end]);
        assert_eq!(r.text, "<");
    }
    #[test]
    fn anthropic_reply_goes_back_unchanged() {
        let (r, text, _) = play(true, &[
            json!({"type": "message_start", "message": {"usage": {"input_tokens": 5, "cache_read_input_tokens": 10}}}),
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": "", "signature": ""}}),
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "sig"}}),
            json!({"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}}),
            json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "hi"}}),
            json!({"type": "content_block_start", "index": 2, "content_block": {"type": "tool_use", "id": "t", "name": "read_file", "input": {}}}),
            json!({"type": "content_block_delta", "index": 2, "delta": {"type": "input_json_delta", "partial_json": "{\"path\":\"a\"}"}}),
            json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 9}}),
            json!({"type": "message_stop"}),
        ]);
        assert_eq!((text.as_str(), r.input, r.output), ("hi", 15, 9));
        let raw = r.raw.clone().unwrap();
        assert_eq!(raw[0], json!({"type": "thinking", "thinking": "", "signature": "sig"}));
        assert_eq!(raw[2]["input"]["path"], "a");
        // the same model gets it back as it was; another model gets only the text and the call
        let msgs = [Msg::User { text: "q".into(), files: vec![] }, Msg::Assistant { text: r.text, calls: r.calls, raw: r.raw, by: "c|m".into() }, Msg::Tool { id: "t".into(), name: "read_file".into(), out: "x".into(), ok: true }];
        let c = conn(Kind::Anthropic, "https://api.anthropic.com");
        let same = anthropic_body(&c, &Model::named("m", "m"), "s", &msgs, &crate::tools::specs(), "", "c|m");
        assert_eq!(same["messages"][1]["content"], raw);
        let other = anthropic_body(&c, &Model::named("n", "n"), "s", &msgs, &crate::tools::specs(), "", "c|n");
        assert_eq!(other["messages"][1]["content"][0]["type"], "text");
        assert_eq!(other["messages"][2]["content"][0]["type"], "tool_result");
        let oa = openai_body(&Model::named("n", "n"), "s", &msgs, &crate::tools::specs(), "", "d|n");
        assert_eq!(oa["messages"][2]["tool_calls"][0]["function"]["arguments"], "{\"path\":\"a\"}");
    }
    #[test]
    fn urls_people_paste() {
        let f = |k, u| clean_url(k, u);
        assert_eq!(f(Kind::Openai, "https://api.openai.com/v1/chat/completions/").unwrap(), "https://api.openai.com/v1");
        assert_eq!(f(Kind::Openai, "localhost:11434").unwrap(), "http://localhost:11434/v1");
        assert_eq!(f(Kind::Anthropic, "https://api.anthropic.com/v1/messages").unwrap(), "https://api.anthropic.com");
        assert_eq!(f(Kind::Openai, "https://api.z.ai/api/paas/v4").unwrap(), "https://api.z.ai/api/paas/v4");
        assert!(f(Kind::Openai, "http://example.com/v1").is_err());
        assert!(f(Kind::Openai, "http://localhost.evil.com/v1").is_err());
        assert!(f(Kind::Openai, "http://localhost@evil.com/v1").is_err());
        assert!(f(Kind::Openai, "http://192.168.1.5:8080").is_ok());
        assert!(f(Kind::Openai, "file:///c:/x").is_err());
    }
}

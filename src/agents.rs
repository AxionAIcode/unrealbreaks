//! Accounts: runs the user's own installed Claude Code or Codex, unmodified and with its own sign-in.
//! This app never sees, asks for or stores those logins.
use crate::{api::File, config::{self, Model}, engine::Run, tools};
use serde_json::{json, Value};
use std::{io::{BufRead, BufReader, Read, Write}, path::{Path, PathBuf}, process::{Child, ChildStdin, Command, Stdio}, sync::{mpsc, Arc, Mutex}, time::Duration};

pub struct Job<'a> { pub run: &'a Run, pub folder: &'a Path, pub model: &'a str, pub effort: &'a str, pub session: Option<&'a str>, pub prompt: &'a str, pub images: &'a [File] }
#[derive(Default)]
pub struct Out { pub text: String, pub session: Option<String>, pub tokens: u64, pub context: Option<u64>, pub error: Option<String> }

/// Find a program on PATH, including the .cmd files npm installs on Windows.
pub fn find(name: &str) -> Option<PathBuf> {
    let exts: &[&str] = if cfg!(windows) { &[".exe", ".cmd"] } else { &[""] };
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&std::env::var_os("PATH")?).collect();
    // the usual places, for when PATH is incomplete
    if let Some(h) = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from) { dirs.extend([h.join(".local").join("bin"), h.join(".npm-global").join("bin")]); }
    if cfg!(unix) { dirs.extend(["/opt/homebrew/bin".into(), "/usr/local/bin".into()]); }
    if let Some(a) = std::env::var_os("APPDATA") { dirs.push(PathBuf::from(a).join("npm")); }
    dirs.iter().flat_map(|d| exts.iter().map(move |e| d.join(format!("{name}{e}")))).find(|p| p.is_file())
}

/// "ready", "signed-out" or "missing"
pub fn status(name: &str) -> &'static str {
    let Some(p) = find(name) else { return "missing" };
    let mut c = Command::new(p);
    c.args(if name == "claude" { ["auth", "status"] } else { ["login", "status"] });
    tools::hide(&mut c);
    match c.stdin(Stdio::null()).output() {
        Ok(o) if name == "claude" => match serde_json::from_slice::<Value>(&o.stdout) { Ok(v) if v["loggedIn"] == true => "ready", _ => "signed-out" },
        Ok(o) if o.status.success() => "ready",
        _ => "signed-out",
    }
}

/// Run the program's own sign-in, in this terminal or in a new one. Everything about the login happens there.
pub fn sign_in(name: &str, here: bool) -> Result<(), String> {
    let p = find(name).ok_or("That program isn't installed.")?;
    let args: &[&str] = if name == "claude" { &["auth", "login"] } else { &["login"] };
    if !here { return crate::os::in_terminal(&p, args) }
    Command::new(p).args(args).status().map(|_| ()).map_err(|e| format!("Couldn't start the sign-in: {e}"))
}

struct Proc { child: Child, stdin: Option<ChildStdin>, rx: mpsc::Receiver<Value>, err: Arc<Mutex<String>> }
impl Proc {
    fn start(name: &str, args: &[&str], dir: &Path) -> Result<Proc, String> {
        let p = find(name).ok_or_else(|| format!("{name} isn't installed on this computer."))?;
        let mut c = Command::new(p);
        tools::hide(&mut c);
        // a leftover marker from a parent session makes Claude Code think it is nested
        let mut child = c.args(args).current_dir(dir).env_remove("CLAUDECODE").env_remove("CLAUDE_CODE_ENTRYPOINT")
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| format!("Couldn't start {name}: {e}"))?;
        let (tx, rx) = mpsc::channel();
        let out = child.stdout.take().unwrap();
        std::thread::spawn(move || for l in BufReader::new(out).lines().map_while(Result::ok) {
            if let Ok(v) = serde_json::from_str(&l) { if tx.send(v).is_err() { break } }
        });
        let err = Arc::new(Mutex::new(String::new()));
        let (e2, mut se) = (err.clone(), child.stderr.take().unwrap());
        std::thread::spawn(move || { let mut b = [0; 2048]; while let Ok(n @ 1..) = se.read(&mut b) { let mut e = e2.lock().unwrap(); *e += &String::from_utf8_lossy(&b[..n]); if e.len() > 8000 { let t = tools::clip(&e, 4000); *e = t } } });
        Ok(Proc { stdin: child.stdin.take(), child, rx, err })
    }
    fn send(&mut self, v: Value) { if let Some(s) = &mut self.stdin { let _ = writeln!(s, "{v}").and_then(|_| s.flush()); } }
    /// The next message, or None once the program has ended or the user pressed Stop.
    fn next(&mut self, run: &Run) -> Option<Value> {
        loop {
            if run.stopped() { return None }
            match self.rx.recv_timeout(Duration::from_millis(50)) { Ok(v) => return Some(v), Err(mpsc::RecvTimeoutError::Timeout) => {} Err(_) => return None }
        }
    }
    fn died(&self, name: &str) -> String {
        std::thread::sleep(Duration::from_millis(100));
        let e = self.err.lock().unwrap();
        format!("{name} ended before it finished.\n{}", tools::clip(e.trim(), 1200))
    }
}
impl Drop for Proc {
    fn drop(&mut self) {
        self.stdin = None; // asks it to finish and save its session
        for _ in 0..40 { if let Ok(Some(_)) = self.child.try_wait() { return } std::thread::sleep(Duration::from_millis(50)); }
        tools::kill_tree(self.child.id());
        let _ = self.child.wait();
    }
}

pub fn claude_models() -> Vec<Model> {
    [("default", "Your Claude Code default"), ("opus", "Opus"), ("sonnet", "Sonnet"), ("haiku", "Haiku"), ("fable", "Fable")].iter().map(|(a, b)| Model { efforts: Some(config::EFFORTS.map(String::from).to_vec()), ..Model::named(a, b) }).collect()
}

fn rel(root: &Path, p: &str) -> String { Path::new(p).strip_prefix(root).map(|p| p.to_string_lossy().into_owned()).unwrap_or(p.into()).replace('\\', "/") }

fn claude_view(root: &Path, id: &str, name: &str, a: &Value) -> Value {
    let s = |k: &str| a[k].as_str().unwrap_or("");
    let mut v = match name {
        "Read" | "NotebookRead" => json!({"kind": "read", "path": rel(root, s("file_path"))}),
        "Glob" | "LS" => json!({"kind": "list", "path": rel(root, s("path")), "pattern": a["pattern"]}),
        "Grep" => json!({"kind": "search", "query": a["pattern"]}),
        "Edit" => json!({"kind": "edit", "path": rel(root, s("file_path")), "diff": tools::diff(s("old_string"), s("new_string"))}),
        "Write" => json!({"kind": "edit", "path": rel(root, s("file_path")), "new": !Path::new(s("file_path")).exists(),
            "diff": tools::diff(&std::fs::read_to_string(s("file_path")).unwrap_or_default(), s("content"))}),
        "Bash" | "PowerShell" => json!({"kind": "run", "cmd": a["command"]}),
        n => json!({"kind": "other", "name": n, "detail": tools::clip(["description", "query", "url", "prompt", "subject"].iter().find_map(|k| a[*k].as_str()).unwrap_or(""), 300)}),
    };
    v["t"] = json!("tool");
    v["id"] = json!(id);
    v
}

pub fn claude(j: &Job) -> Out {
    let (run, mut o) = (j.run, Out::default());
    let mode = if run.plan { "plan" } else { "manual" }; // approvals are answered below, with this app's own setting
    let mut args = vec!["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--include-partial-messages", "--permission-prompt-tool", "stdio", "--permission-mode", mode];
    if !j.model.is_empty() { args.extend(["--model", j.model]) }
    if !j.effort.is_empty() { args.extend(["--effort", j.effort]) }
    if let Some(s) = j.session { args.extend(["--resume", s]) }
    let mut p = match Proc::start("claude", &args, j.folder) { Ok(p) => p, Err(e) => { o.error = Some(e); return o } };
    let mut content: Vec<Value> = j.images.iter().map(|f| json!({"type": "image", "source": {"type": "base64", "media_type": f.mime, "data": f.data}})).collect();
    content.push(json!({"type": "text", "text": j.prompt}));
    p.send(json!({"type": "control_request", "request_id": "init", "request": {"subtype": "initialize"}}));
    p.send(json!({"type": "user", "message": {"role": "user", "content": content}}));
    let (mut shown, mut finished) = (std::collections::HashMap::<String, String>::new(), false);
    while let Some(v) = p.next(run) {
        if let Some(s) = v["session_id"].as_str() { o.session = Some(s.into()) }
        let sub = v["parent_tool_use_id"].is_string(); // a helper agent's own steps stay inside its one card
        match v["type"].as_str().unwrap_or("") {
            "stream_event" if !sub => {
                let e = &v["event"];
                match e["type"].as_str().unwrap_or("") {
                    "content_block_start" if e["content_block"]["type"] == "text" && !o.text.is_empty() && !o.text.ends_with('\n') => { o.text += "\n\n"; run.text("\n\n") }
                    "content_block_start" if e["content_block"]["type"] == "tool_use" => run.emit(json!({"t": "draft", "name": e["content_block"]["name"], "size": 0})),
                    "content_block_delta" => {
                        if let Some(s) = e["delta"]["text"].as_str() { o.text += s; run.text(s) }
                        if let Some(s) = e["delta"]["thinking"].as_str() { run.think(s) }
                    }
                    "message_start" => {
                        let u = &e["message"]["usage"];
                        let n: u64 = ["input_tokens", "cache_read_input_tokens", "cache_creation_input_tokens"].iter().filter_map(|k| u[*k].as_u64()).sum();
                        if n > 0 { o.tokens = n }
                    }
                    _ => {}
                }
            }
            "assistant" if !sub => for b in v["message"]["content"].as_array().into_iter().flatten().filter(|b| b["type"] == "tool_use") {
                let (id, name) = (b["id"].as_str().unwrap_or(""), b["name"].as_str().unwrap_or(""));
                if name == "AskUserQuestion" || name == "ExitPlanMode" { continue }
                if shown.insert(id.into(), name.into()).is_none() { run.emit(claude_view(j.folder, id, name, &b["input"])) }
            },
            "user" if !sub => for b in v["message"]["content"].as_array().into_iter().flatten().filter(|b| b["type"] == "tool_result") {
                let id = b["tool_use_id"].as_str().unwrap_or("");
                let Some(name) = shown.get(id) else { continue };
                let ok = b["is_error"] != true;
                let out = b["content"].as_str().map(String::from).unwrap_or_else(|| b["content"].as_array().into_iter().flatten().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n"));
                run.done_tool(id, ok, if !ok || matches!(name.as_str(), "Bash" | "PowerShell" | "Grep") { &out } else { "" });
            },
            "control_request" if v["request"]["subtype"] == "can_use_tool" => {
                let r = &v["request"];
                let (name, input) = (r["tool_name"].as_str().unwrap_or(""), &r["input"]);
                let id = r["tool_use_id"].as_str().or(v["request_id"].as_str()).unwrap_or("").to_string();
                let answer = match name {
                    "AskUserQuestion" => json!({"behavior": "deny", "message": "This app can't show question cards. Ask in your reply instead, then stop."}),
                    "ExitPlanMode" => {
                        let plan = input["plan"].as_str().unwrap_or("");
                        if !plan.is_empty() { let s = format!("\n\n{plan}"); o.text += &s; run.text(&s) }
                        json!({"behavior": "deny", "message": "The user is reading the plan and will switch to Build when they agree. Stop here."})
                    }
                    _ => {
                        if shown.insert(id.clone(), name.into()).is_none() { run.emit(claude_view(j.folder, &id, name, input)) }
                        let kind = match name { "Edit" | "Write" | "MultiEdit" | "NotebookEdit" if input["file_path"].as_str().is_some_and(|f| tools::resolve(j.folder, f).1) => "edit", "Bash" | "PowerShell" => "run", _ => "outside" };
                        if (name == "Read" && input["file_path"].as_str().is_some_and(|f| tools::is_extra(j.folder, f))) || run.ask(&id, kind) { json!({"behavior": "allow", "updatedInput": input}) } else { json!({"behavior": "deny", "message": "The user said no to this."}) }
                    }
                };
                p.send(json!({"type": "control_response", "response": {"subtype": "success", "request_id": v["request_id"], "response": answer}}));
            }
            "result" => {
                finished = true;
                if v["is_error"] == true {
                    let m = v["result"].as_str().filter(|m| !m.is_empty()).map(String::from).unwrap_or_else(|| v["errors"].as_array().into_iter().flatten().filter_map(|e| e.as_str()).collect::<Vec<_>>().join("\n"));
                    o.error = Some(format!("Claude Code couldn't finish.\n{m}"));
                }
                o.tokens += v["usage"]["output_tokens"].as_u64().unwrap_or(0);
                o.context = v["modelUsage"].as_object().and_then(|m| m.values().filter_map(|m| m["contextWindow"].as_u64()).max());
                break;
            }
            _ => {}
        }
    }
    if !finished && !run.stopped() { o.error = Some(p.died("Claude Code")) }
    if run.stopped() { tools::kill_tree(p.child.id()) }
    o
}

fn hello(p: &mut Proc) {
    p.send(json!({"id": 1, "method": "initialize", "params": {"clientInfo": {"name": "unrealbreaks", "title": "UnrealBreaks", "version": env!("CARGO_PKG_VERSION")}}}));
    p.send(json!({"method": "initialized"}));
}

pub fn codex_models() -> Result<Vec<Model>, String> {
    let mut p = Proc::start("codex", &["app-server"], &std::env::temp_dir())?;
    hello(&mut p);
    p.send(json!({"id": 2, "method": "model/list", "params": {}}));
    while let Ok(v) = p.rx.recv_timeout(Duration::from_secs(20)) {
        if v["id"] != 2 { continue }
        // the default in Codex's settings may not be allowed for this account, so only offer what Codex lists
        let mut ms: Vec<&Value> = v["result"]["data"].as_array().into_iter().flatten().filter(|m| m["hidden"] != true).collect();
        ms.sort_by_key(|m| m["isDefault"] != true);
        let ms: Vec<Model> = ms.iter().filter_map(|m| Some(Model { efforts: m["supportedReasoningEfforts"].as_array().map(|e| config::efforts(e.iter().filter_map(|x| x["reasoningEffort"].as_str()))), ..Model::named(m["model"].as_str()?, m["displayName"].as_str().unwrap_or("")) })).collect();
        return if ms.is_empty() { Err("Codex didn't list any models. Is it signed in?".into()) } else { Ok(ms) };
    }
    Err(p.died("Codex"))
}

/// Codex sends a unified diff for changes and the plain content for new files.
fn unified(kind: &str, d: &str) -> Value {
    let lines: Vec<Value> = d.lines().filter(|l| !l.starts_with("@@") && !l.starts_with("--- ") && !l.starts_with("+++ ") && !l.starts_with('\\')).map(|l| match kind {
        "add" => json!(["+", l]),
        "delete" => json!(["-", l]),
        _ => { let c = l.chars().next().filter(|c| "+-".contains(*c)); json!([c.map(String::from).unwrap_or(" ".into()), l.get(1..).unwrap_or("")]) }
    }).collect();
    let n = |s: &str| lines.iter().filter(|l| l[0] == s).count();
    json!({"removed": n("-"), "added": n("+"), "cut": lines.len() > 160, "lines": lines.iter().take(160).collect::<Vec<_>>()})
}

/// One card per file or command, with ids that approvals can point back to.
fn codex_view(root: &Path, i: &Value) -> Vec<Value> {
    let id = i["id"].as_str().unwrap_or("");
    let mut out = match i["type"].as_str().unwrap_or("") {
        "commandExecution" => {
            let acts = i["commandActions"].as_array().cloned().unwrap_or_default();
            match acts.first() {
                Some(a) if acts.len() == 1 && a["type"] == "read" => vec![json!({"kind": "read", "path": rel(root, a["path"].as_str().unwrap_or(""))})],
                Some(a) if acts.len() == 1 && a["type"] == "search" && a["query"].is_string() => vec![json!({"kind": "search", "query": a["query"]})],
                Some(a) if acts.len() == 1 && a["type"] == "listFiles" => vec![json!({"kind": "list", "path": rel(root, a["path"].as_str().unwrap_or("."))})],
                _ => vec![json!({"kind": "run", "cmd": i["command"]})],
            }
        }
        "fileChange" => i["changes"].as_array().into_iter().flatten().map(|c| {
            let k = c["kind"]["type"].as_str().or(c["kind"].as_str()).unwrap_or("update");
            json!({"kind": "edit", "path": rel(root, c["path"].as_str().unwrap_or("")), "new": k == "add", "diff": unified(k, c["diff"].as_str().unwrap_or(""))})
        }).collect(),
        "mcpToolCall" => vec![json!({"kind": "other", "name": i["tool"], "detail": i["server"]})],
        "webSearch" => vec![json!({"kind": "other", "name": "Web search", "detail": i["query"]})],
        _ => vec![],
    };
    let many = out.len();
    for (n, v) in out.iter_mut().enumerate() { v["t"] = json!("tool"); v["id"] = json!(if n + 1 == many { id.to_string() } else { format!("{id}#{n}") }); }
    out
}

/// Some(inside the project?) when Codex recognised the whole command as only reading, listing or searching.
fn only_reads(root: &Path, i: &Value) -> Option<bool> {
    let acts = i["commandActions"].as_array().filter(|a| !a.is_empty())?;
    if !acts.iter().all(|a| matches!(a["type"].as_str(), Some("read" | "listFiles" | "search"))) { return None }
    Some(acts.iter().all(|a| a["path"].as_str().is_none_or(|p| crate::tools::resolve(root, p).1)))
}

pub fn codex(j: &Job) -> Out {
    let (run, mut o) = (j.run, Out::default());
    let mut p = match Proc::start("codex", &["app-server"], j.folder) { Ok(p) => p, Err(e) => { o.error = Some(e); return o } };
    let ask = if run.plan { "never" } else { "untrusted" }; // Codex asks, and this app's own setting answers
    let sandbox = if run.plan { "read-only" } else { "workspace-write" };
    let mut t = json!({"cwd": j.folder, "approvalPolicy": ask, "sandbox": sandbox});
    if !j.model.is_empty() { t["model"] = json!(j.model) }
    hello(&mut p);
    let method = match j.session { Some(s) => { t["threadId"] = json!(s); "thread/resume" } None => "thread/start" };
    p.send(json!({"id": 2, "method": method, "params": t}));
    let (mut turn, mut finished, mut pics) = (String::new(), false, vec![]);
    let mut shown = std::collections::HashMap::<String, usize>::new();
    let mut reads = std::collections::HashMap::<String, bool>::new();
    while let Some(v) = p.next(run) {
        let (m, a) = (v["method"].as_str().unwrap_or(""), &v["params"]);
        if m.is_empty() {
            if !v["error"].is_null() && v["id"] != 1 { o.error = Some(format!("Codex couldn't finish.\n{}", v["error"]["message"].as_str().unwrap_or(""))); finished = true; break }
            if v["id"] == 2 {
                o.session = v["result"]["thread"]["id"].as_str().map(String::from);
                let mut input = vec![json!({"type": "text", "text": j.prompt})];
                for (n, f) in j.images.iter().enumerate() {
                    use base64::Engine;
                    let path = std::env::temp_dir().join(format!("ub-{}-{n}.{}", std::process::id(), f.mime.trim_start_matches("image/")));
                    if base64::engine::general_purpose::STANDARD.decode(&f.data).ok().and_then(|b| std::fs::write(&path, b).ok()).is_some() { input.push(json!({"type": "localImage", "path": path})); pics.push(path) }
                }
                let mut t = json!({"threadId": o.session, "input": input, "summary": "auto"});
                if !j.effort.is_empty() { t["effort"] = json!(j.effort) }
                p.send(json!({"id": 3, "method": "turn/start", "params": t}));
            }
            if v["id"] == 3 { turn = v["result"]["turn"]["id"].as_str().unwrap_or("").into() }
            continue;
        }
        if !v["id"].is_null() {
            let id = a["itemId"].as_str().unwrap_or("").to_string();
            let answer = match m {
                "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                    let kind = if m.contains("file") { if a["grantRoot"].is_string() { "outside" } else { "edit" } } else { "run" };
                    if !shown.contains_key(&id) { run.emit(json!({"t": "tool", "id": id, "kind": "run", "cmd": a["command"].as_str().or(a["reason"].as_str()).unwrap_or("A change outside the project folder")})); shown.insert(id.clone(), 1); }
                    let read = reads.get(&id).copied().filter(|_| kind == "run");
                    let kind = if read == Some(false) { "outside" } else { kind };
                    json!({"decision": if read == Some(true) || run.ask(&id, kind) { "accept" } else { "decline" }})
                }
                _ => { p.send(json!({"id": v["id"], "error": {"code": -32601, "message": "Not supported by this app"}})); continue }
            };
            p.send(json!({"id": v["id"], "result": answer}));
            continue;
        }
        match m {
            "item/started" => {
                let i = &a["item"];
                if i["type"] == "agentMessage" && !o.text.is_empty() { o.text += "\n\n"; run.text("\n\n") }
                if let Some(inside) = only_reads(j.folder, i) { reads.insert(i["id"].as_str().unwrap_or("").into(), inside); }
                let vs = codex_view(j.folder, i);
                if !vs.is_empty() { shown.insert(i["id"].as_str().unwrap_or("").into(), vs.len()); }
                for v in vs { run.emit(v) }
            }
            "item/agentMessage/delta" => { let s = a["delta"].as_str().unwrap_or(""); o.text += s; run.text(s) }
            "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => run.think(a["delta"].as_str().unwrap_or("")),
            "item/reasoning/summaryPartAdded" => run.think("\n\n"),
            "item/commandExecution/outputDelta" => run.emit(json!({"t": "out", "id": a["itemId"], "s": a["delta"]})),
            "item/completed" => {
                let i = &a["item"];
                let id = i["id"].as_str().unwrap_or("");
                if let Some(n) = shown.get(id) {
                    let ok = !matches!(i["status"].as_str(), Some("failed" | "declined"));
                    for k in 0..n - 1 { run.done_tool(&format!("{id}#{k}"), ok, "") }
                    run.done_tool(id, ok, i["aggregatedOutput"].as_str().unwrap_or(""));
                }
            }
            "thread/tokenUsage/updated" => { o.tokens = a["tokenUsage"]["last"]["totalTokens"].as_u64().unwrap_or(0); o.context = a["tokenUsage"]["modelContextWindow"].as_u64() }
            "error" if a["willRetry"] != true => o.error = Some(format!("Codex couldn't finish.\n{}", a["error"]["message"].as_str().unwrap_or(""))),
            "turn/completed" => {
                finished = true;
                if let Some(e) = a["turn"]["error"]["message"].as_str() { o.error = Some(format!("Codex couldn't finish.\n{e}")) }
                break;
            }
            _ => {}
        }
    }
    if run.stopped() && !turn.is_empty() { p.send(json!({"id": 4, "method": "turn/interrupt", "params": {"threadId": o.session, "turnId": turn}})); std::thread::sleep(Duration::from_millis(300)); }
    if !finished && !run.stopped() { o.error = Some(p.died("Codex")) }
    for f in pics { let _ = std::fs::remove_file(f); }
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Needs Codex installed and signed in: cargo test -- --ignored
    #[test]
    #[ignore]
    fn codex_lists_models() { let m = codex_models().unwrap(); println!("{:?}", m.iter().map(|m| &m.id).collect::<Vec<_>>()); assert!(!m.is_empty()) }
    #[test]
    fn codex_reads() {
        let root = std::env::temp_dir();
        let f = |acts: Value| only_reads(&root, &json!({"commandActions": acts}));
        assert_eq!(f(json!([{"type": "read", "path": "a.txt"}, {"type": "search", "query": "x"}])), Some(true));
        assert_eq!(f(json!([{"type": "read", "path": "../../a.txt"}])), Some(false));
        assert_eq!(f(json!([{"type": "read", "path": "a.txt"}, {"type": "unknown"}])), None);
        assert_eq!(f(json!([])), None);
    }
    #[test]
    fn codex_diffs() {
        let v = unified("update", "@@ -1,2 +1,2 @@\n-a\n+b\n c");
        assert_eq!((v["removed"].as_u64(), v["added"].as_u64(), &v["lines"][2]), (Some(1), Some(1), &json!([" ", "c"])));
        assert_eq!(unified("add", "x\ny")["added"], 2);
    }
}

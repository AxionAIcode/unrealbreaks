//! Skills and plugins: folders people put in the home folder.
//! A skill is a folder with a SKILL.md (agentskills.io). A plugin is a folder with any of skills/, commands/ and .mcp.json,
//! the same layout Claude Code uses, so its plugins can be copied in.
use crate::{agents, api, config::{self, Config}, tools::{self, Spec}};
use serde_json::{json, Map, Value};
use std::{collections::HashMap, fs, io::{BufRead, BufReader, Read, Write}, path::{Path, PathBuf}, process::{Child, ChildStdin, Command, Stdio}, sync::{mpsc, Arc, Mutex}, time::{Duration, Instant}};

/* ── Skills ── */

#[derive(Clone, Debug)]
pub struct Skill {
    pub name: String,
    pub description: String,
    /// its SKILL.md, or a plugin's command
    pub file: PathBuf,
    /// "" for the user's own, "project", or the plugin's name
    pub from: String,
    /// only the user starts it, with /name
    pub manual: bool,
}

/// The `key: value` lines between the first two `---`, and the text after them. Values can be quoted or continue on indented lines.
fn front(t: &str) -> (HashMap<String, String>, String) {
    let t = t.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let Some((head, body)) = t.strip_prefix("---\n").and_then(|r| r.split_once("\n---")) else { return (HashMap::new(), t) };
    let (mut m, mut last) = (HashMap::<String, String>::new(), String::new());
    for l in head.lines() {
        if l.starts_with([' ', '\t']) {
            if let Some(v) = m.get_mut(&last) { if !v.is_empty() { v.push(' ') } v.push_str(l.trim()); }
        } else if let Some((k, v)) = l.split_once(':') {
            let v = v.trim();
            let v = if v.starts_with(['>', '|']) { "" } else { ['"', '\''].iter().find_map(|q| v.strip_prefix(*q)?.strip_suffix(*q)).unwrap_or(v) };
            last = k.trim().to_string();
            m.insert(last.clone(), v.into());
        }
    }
    (m, body.split_once('\n').map(|x| x.1).unwrap_or("").to_string())
}

fn read_skill(file: PathBuf, fallback: &str, from: &str) -> Option<Skill> {
    let (m, body) = front(&fs::read_to_string(&file).ok()?);
    let get = |k: &str| m.get(k).map(|s| s.trim()).filter(|s| !s.is_empty());
    let name: String = get("name").unwrap_or(fallback).split_whitespace().collect::<Vec<_>>().join("-").replace('/', "-").chars().take(64).collect();
    // without a description the AI can't know when to use it, so only the user can start it
    let manual = get("description").is_none() || get("disable-model-invocation") == Some("true");
    let description = get("description").map(String::from).unwrap_or_else(|| body.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim_start_matches('#').trim().into());
    Some(Skill { name, description: description.chars().take(1024).collect(), file, from: from.into(), manual })
}

/// Folders with a SKILL.md, a few levels deep, so a collection can be dropped in whole.
fn scan(dir: &Path, from: &str, depth: u32, out: &mut Vec<Skill>) {
    let mut ds: Vec<_> = fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    ds.sort();
    for d in ds {
        let name = d.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if name.starts_with('.') || name == "node_modules" { continue }
        if d.join("SKILL.md").is_file() { out.extend(read_skill(d.join("SKILL.md"), &name, from)) }
        else if depth > 0 { scan(&d, from, depth - 1, out) }
    }
}

pub fn project_skills(folder: &Path) -> Vec<Skill> {
    let mut v = vec![];
    for d in [".agents", ".claude"] { scan(&folder.join(d).join("skills"), "project", 1, &mut v) }
    v
}

/// The user's own skills and those of plugins that are on, including skills that are switched off.
pub fn all_skills(cfg: &Config) -> Vec<Skill> {
    let mut v = vec![];
    scan(&config::home().join("skills"), "", 3, &mut v);
    for p in plugins(cfg).into_iter().filter(|p| p.on) { v.extend(p.skills) }
    v
}

/// What can be used in a chat. A project's skill wins over the user's own with the same name.
pub fn skills(cfg: &Config, folder: Option<&Path>) -> Vec<Skill> {
    let mut v: Vec<Skill> = vec![];
    for s in folder.map(project_skills).unwrap_or_default().into_iter().chain(all_skills(cfg)) {
        if !cfg.skills_off.contains(&s.name) && !v.iter().any(|x| x.name == s.name) { v.push(s) }
    }
    v
}

impl Skill {
    pub fn dir(&self) -> &Path { self.file.parent().unwrap_or(Path::new("")) }
    /// The instructions, with where its other files are.
    pub fn text(&self, args: &str) -> Result<String, String> {
        let t = fs::read_to_string(&self.file).map_err(|e| format!("Can't read the skill {}: {e}", self.name))?;
        let dir = self.dir().to_string_lossy();
        // a skill of a plugin sits in <plugin>/skills/<name>, a command in <plugin>/commands
        let root = config::home().join("plugins").join(&self.from).to_string_lossy().into_owned();
        let body = tools::clip(front(&t).1.trim(), 100_000).replace("${CLAUDE_SKILL_DIR}", &dir).replace("${CLAUDE_PLUGIN_ROOT}", &root).replace("$ARGUMENTS", args);
        let mut files = vec![];
        if self.file.ends_with("SKILL.md") { tools::walk(self.dir(), "", &mut |p| { if p != self.file { files.push(p.strip_prefix(self.dir()).unwrap_or(p).to_string_lossy().replace('\\', "/")) } files.len() < 60 }); }
        let more = if files.is_empty() { String::new() } else { format!("\n\nThis skill's folder is {dir}. Paths in the instructions are relative to it. Its other files:\n{}", files.join("\n")) };
        Ok(format!("<skill name=\"{}\">\n{body}{more}\n</skill>", self.name))
    }
}

/// `/name the rest` becomes the skill's instructions and the rest. Anything else stays as it is.
pub fn expand(text: &str, skills: &[Skill]) -> Result<String, String> {
    let Some((name, rest)) = text.strip_prefix('/').map(|t| t.split_once(char::is_whitespace).unwrap_or((t, ""))) else { return Ok(text.into()) };
    let Some(s) = skills.iter().find(|s| s.name.eq_ignore_ascii_case(name)) else { return Ok(text.into()) };
    let rest = rest.trim();
    Ok(format!("{}\n\nUse the skill above{}", s.text(rest)?, if rest.is_empty() { ".".into() } else { format!(" for this:\n\n{rest}") }))
}

/// The tool that loads a skill when the AI decides it fits. Its description lists what there is.
pub fn skill_tool(skills: &[Skill]) -> Option<Spec> {
    let list: Vec<_> = skills.iter().filter(|s| !s.manual).map(|s| format!("- {}: {}", s.name, s.description)).collect();
    (!list.is_empty()).then(|| ("use_skill".into(), format!("Load the full instructions of a skill the user added. Call it before you start when a task matches one of these:\n{}", tools::clip(&list.join("\n"), 24_000)),
        json!({"type": "object", "properties": {"name": {"type": "string", "description": "The skill's name"}}, "required": ["name"], "additionalProperties": false})))
}

/* ── Plugins ── */

#[derive(Clone, Debug, PartialEq)]
pub struct Server { pub plugin: String, pub name: String, pub spec: Value }
pub struct Plugin { pub name: String, pub description: String, pub on: bool, pub skills: Vec<Skill>, pub servers: Vec<Server> }

fn read_json(p: &Path) -> Value { fs::read_to_string(p).ok().and_then(|t| serde_json::from_str(t.trim_start_matches('\u{feff}')).ok()).unwrap_or(Value::Null) }

pub fn plugins(cfg: &Config) -> Vec<Plugin> {
    let mut ds: Vec<_> = fs::read_dir(config::home().join("plugins")).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    ds.sort();
    ds.into_iter().filter_map(|d| {
        let name = d.file_name()?.to_string_lossy().into_owned();
        if name.starts_with('.') { return None }
        let about = read_json(&d.join(".claude-plugin").join("plugin.json"));
        let mut skills = vec![];
        scan(&d.join("skills"), &name, 2, &mut skills);
        for e in fs::read_dir(d.join("commands")).into_iter().flatten().flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x == "md") { let stem = p.file_stem()?.to_string_lossy().into_owned(); skills.extend(read_skill(p, &stem, &name).map(|s| Skill { manual: true, name: stem.clone(), ..s })) }
        }
        let file = read_json(&d.join(".mcp.json"));
        let list = [&file["mcpServers"], &file, &about["mcpServers"]].into_iter().find_map(|v| v.as_object().filter(|o| o.values().all(|s| s["command"].is_string() || s["url"].is_string())));
        let servers = list.into_iter().flatten().map(|(n, s)| Server { plugin: name.clone(), name: n.clone(), spec: s.clone() }).collect();
        Some(Plugin { on: cfg.plugins.contains(&name), description: about["description"].as_str().unwrap_or("").into(), skills, servers, name })
    }).collect()
}

fn copy(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for e in fs::read_dir(from)?.flatten() {
        let (t, name) = (e.file_type()?, e.file_name());
        // links could point anywhere on this computer
        if t.is_symlink() || name == ".git" || name == "node_modules" { continue }
        if t.is_dir() { copy(&e.path(), &to.join(&name))? } else { fs::copy(e.path(), to.join(&name))?; }
    }
    Ok(())
}

/// Copy in a folder that holds a skill, several skills or a plugin. Returns ("skill" or "plugin", its name).
pub fn add_folder(from: &Path, name: Option<&str>) -> Result<(&'static str, String), String> {
    let name = name.map(String::from).or_else(|| from.file_name().map(|n| n.to_string_lossy().into_owned())).and_then(|n| config::safe_name(n.trim_start_matches('.'))).ok_or("That folder can't be used.")?;
    let plugin = [".mcp.json", ".claude-plugin", "commands"].iter().any(|x| from.join(x).exists());
    let mut found = vec![];
    if !plugin && !from.join("SKILL.md").is_file() { scan(from, "", 3, &mut found); if found.is_empty() { return Err("There is no skill (a folder with a SKILL.md) or plugin in there.".into()) } }
    let kind = if plugin { "plugin" } else { "skill" };
    let to = config::home().join(if plugin { "plugins" } else { "skills" }).join(&name);
    if to.exists() { return Err(format!("You already have a {kind} called {name}. Remove it first to replace it.")) }
    copy(from, &to).map_err(|e| { let _ = fs::remove_dir_all(&to); format!("Couldn't copy it: {e}") })?;
    Ok((kind, name))
}

/// Add from a Git address. A GitHub link to a folder inside a repository works too.
pub fn add_git(url: &str) -> Result<(&'static str, String), String> {
    let url = url.trim().trim_end_matches('/');
    if !url.starts_with("https://") { return Err("The address should start with https://".into()) }
    let (repo, inner) = url.split_once("/tree/").unwrap_or((url, ""));
    let (branch, path) = inner.split_once('/').unwrap_or((inner, ""));
    if path.split(['/', '\\']).any(|p| p == "..") || path.contains(':') { return Err("That address isn't a folder in a repository.".into()) }
    let git = agents::find("git").ok_or("Git isn't installed on this computer. Download the files yourself and use “Add a folder”.")?;
    let tmp = config::home().join("plugins").join(format!(".new-{}", crate::engine::new_id()));
    let mut c = Command::new(git);
    tools::hide(&mut c);
    c.args(["-c", "http.lowSpeedLimit=1000", "-c", "http.lowSpeedTime=20", "clone", "--quiet", "--depth", "1"]);
    if !branch.is_empty() { c.arg(format!("--branch={branch}")); }
    let r = c.arg("--").arg(repo).arg(&tmp).env("GIT_TERMINAL_PROMPT", "0").env("GCM_INTERACTIVE", "never").stdin(Stdio::null()).output().map_err(|e| format!("Couldn't start Git: {e}"));
    let r = r.and_then(|o| {
        if !o.status.success() { return Err(format!("Couldn't download it.\n{}", tools::clip(String::from_utf8_lossy(&o.stderr).trim(), 400))) }
        let last = if path.is_empty() { repo } else { path }.rsplit('/').next().unwrap_or("").trim_end_matches(".git");
        add_folder(&tmp.join(path), Some(last))
    });
    let _ = fs::remove_dir_all(&tmp);
    r
}

fn words(s: &str) -> Vec<String> {
    let (mut v, mut cur, mut quote, mut any) = (vec![], String::new(), None, false);
    for c in s.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (None, '"' | '\'') => { quote = Some(c); any = true }
            (None, c) if c.is_whitespace() => if any || !cur.is_empty() { v.push(std::mem::take(&mut cur)); any = false },
            _ => cur.push(c),
        }
    }
    if any || !cur.is_empty() { v.push(cur) }
    v
}

fn key_id(plugin: &str, url: &str) -> String { format!("plugin-{plugin}-{}", api::host(url)) }

/// Add one MCP server by address or command. It becomes a plugin folder like any other.
pub fn add_server(name: &str, target: &str, token: &str) -> Result<String, String> {
    let name = config::safe_name(&name.split_whitespace().collect::<Vec<_>>().join("-")).ok_or("Give it a name.")?;
    let target = target.trim();
    let spec = if target.contains("://") {
        if !target.starts_with("https://") && !(target.starts_with("http://") && api::is_local(target)) { return Err("The address should start with https://".into()) }
        json!({"type": "http", "url": target})
    } else {
        let mut w = words(target).into_iter();
        json!({"command": w.next().ok_or("Enter an address or a command.")?, "args": w.collect::<Vec<_>>()})
    };
    let dir = config::home().join("plugins").join(&name);
    if dir.exists() { return Err(format!("You already have a plugin called {name}. Remove it first to replace it.")) }
    if !token.trim().is_empty() { if let Some(u) = spec["url"].as_str() { config::set_key(&key_id(&name, u), token.trim())? } }
    config::write_atomic(&dir.join(".mcp.json"), &serde_json::to_string_pretty(&json!({"mcpServers": {name.clone(): spec}})).unwrap()).map_err(|e| format!("Couldn't save the plugin: {e}"))?;
    Ok(name)
}

pub fn remove_plugin(name: &str) -> Result<(), String> {
    let p = plugins(&Config::default()).into_iter().find(|p| p.name == name).ok_or("That plugin is gone.")?;
    for s in &p.servers { if let Some(u) = s.spec["url"].as_str() { config::delete_key(&key_id(name, u)) } }
    fs::remove_dir_all(config::home().join("plugins").join(name)).map_err(|e| format!("Couldn't remove it: {e}"))
}
pub fn remove_skill(name: &str) -> Result<(), String> {
    let mut v = vec![];
    scan(&config::home().join("skills"), "", 3, &mut v);
    let s = v.into_iter().find(|s| s.name == name).ok_or("That skill is gone.")?;
    fs::remove_dir_all(s.dir()).map_err(|e| format!("Couldn't remove it: {e}"))
}

/* ── Tools from MCP servers ── */

const NEW: &str = "2026-07-28";
const OLD: &str = "2025-11-25";

struct Fault { code: i64, msg: String, /** the connection is of no use any more */ dead: bool }
fn dead(msg: impl Into<String>) -> Fault { Fault { code: 0, msg: msg.into(), dead: true } }

enum Wire {
    Pipe { child: Child, stdin: Option<ChildStdin>, rx: mpsc::Receiver<Value>, err: Arc<Mutex<String>> },
    Http { url: String, headers: Vec<(String, String)>, session: Option<String> },
}
struct Client { wire: Wire, /** speaks the version without a handshake */ modern: bool, version: String, next: u64 }

/// Fill in ${NAME} and ${NAME:-default} from the environment.
fn fill(s: &str, root: &Path) -> Result<String, String> {
    let (mut out, mut rest) = (String::new(), s);
    while let Some((a, b)) = rest.split_once("${") {
        let Some((name, after)) = b.split_once('}') else { break };
        let (name, default) = name.split_once(":-").map(|(n, d)| (n, Some(d.to_string()))).unwrap_or((name, None));
        out += a;
        out += &match name {
            "CLAUDE_PLUGIN_ROOT" => root.to_string_lossy().into_owned(),
            "CLAUDE_PLUGIN_DATA" => { let d = root.join("data"); let _ = fs::create_dir_all(&d); d.to_string_lossy().into_owned() }
            n => std::env::var(n).ok().or(default).ok_or(format!("It needs the environment variable {n}."))?,
        };
        rest = after;
    }
    Ok(out + rest)
}

impl Client {
    fn start(s: &Server) -> Result<Client, String> {
        let root = config::home().join("plugins").join(&s.plugin);
        let f = |v: &Value| fill(v.as_str().unwrap_or(""), &root);
        let pairs = |v: &Value| v.as_object().into_iter().flatten().map(|(k, v)| Ok((k.clone(), f(v)?))).collect::<Result<Vec<_>, String>>();
        let wire = if s.spec["url"].is_string() {
            if s.spec["type"] == "sse" { return Err("It uses the old SSE connection, which isn't supported. Ask its maker for the newer address.".into()) }
            let url = f(&s.spec["url"])?;
            if !url.starts_with("https://") && !(url.starts_with("http://") && api::is_local(&url)) { return Err("Its address isn't encrypted (https).".into()) }
            let mut headers = pairs(&s.spec["headers"])?;
            if let Some(k) = config::key(&key_id(&s.plugin, &url)) { headers.push(("authorization".into(), format!("Bearer {k}"))) }
            Wire::Http { url, headers, session: None }
        } else {
            let cmd = f(&s.spec["command"])?;
            let p = if cmd.contains(['/', '\\']) { PathBuf::from(&cmd) } else { agents::find(&cmd).ok_or(format!("The program {cmd} isn't installed on this computer."))? };
            let args = s.spec["args"].as_array().into_iter().flatten().map(f).collect::<Result<Vec<_>, _>>()?;
            let mut c = Command::new(p);
            tools::hide(&mut c);
            let dir = s.spec["cwd"].as_str().map(|d| fill(d, &root)).transpose()?.map(PathBuf::from).unwrap_or(root.clone());
            let mut child = c.args(args).envs(pairs(&s.spec["env"])?).env("CLAUDE_PLUGIN_ROOT", &root).current_dir(dir)
                .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| format!("Couldn't start {cmd}: {e}"))?;
            let (tx, rx) = mpsc::channel();
            let out = child.stdout.take().unwrap();
            std::thread::spawn(move || for l in BufReader::new(out).lines().map_while(Result::ok) { if let Ok(v) = serde_json::from_str(&l) { if tx.send(v).is_err() { break } } });
            let err = Arc::new(Mutex::new(String::new()));
            let (e2, mut se) = (err.clone(), child.stderr.take().unwrap());
            std::thread::spawn(move || { let mut b = [0; 2048]; while let Ok(n @ 1..) = se.read(&mut b) { let mut e = e2.lock().unwrap(); *e += &String::from_utf8_lossy(&b[..n]); if e.len() > 4000 { let t = tools::clip(&e, 2000); *e = t } } });
            Wire::Pipe { stdin: child.stdin.take(), child, rx, err }
        };
        Ok(Client { wire, modern: true, version: NEW.into(), next: 0 })
    }

    fn connect(s: &Server, stopped: &dyn Fn() -> bool) -> Result<Client, String> {
        let mut c = Client::start(s)?;
        let probe = |c: &mut Client| { c.modern = true; c.version = NEW.into(); c.rpc("server/discover", json!({}), 10, stopped).map(|v| v["supportedVersions"].as_array().is_some_and(|a| a.iter().any(|x| x == NEW))) };
        match probe(&mut c) {
            Ok(true) => return Ok(c),
            // some older servers quit when the first message isn't the handshake
            Err(e) if e.dead && matches!(c.wire, Wire::Pipe { .. }) && !stopped() => c = Client::start(s)?,
            Err(e) if e.dead => return Err(e.msg),
            _ => {}
        }
        c.modern = false;
        let who = json!({"name": "UnrealBreaks", "version": env!("CARGO_PKG_VERSION")});
        match c.rpc("initialize", json!({"protocolVersion": OLD, "capabilities": {}, "clientInfo": who}), 120, stopped) {
            Ok(r) => { c.version = r["protocolVersion"].as_str().unwrap_or(OLD).into(); c.notify("notifications/initialized", json!({})); Ok(c) }
            // a new server that was too slow to answer the first question
            Err(e) if !e.dead && probe(&mut c).is_ok_and(|x| x) => { let _ = e; Ok(c) }
            Err(e) => Err(e.msg),
        }
    }

    fn write(&mut self, v: &Value) -> Result<(), Fault> {
        match &mut self.wire {
            Wire::Pipe { stdin: Some(i), .. } => writeln!(i, "{v}").and_then(|_| i.flush()).map_err(|_| dead("It stopped running.")),
            _ => Ok(()),
        }
    }
    fn notify(&mut self, method: &str, params: Value) {
        let v = json!({"jsonrpc": "2.0", "method": method, "params": params});
        if matches!(self.wire, Wire::Pipe { .. }) { let _ = self.write(&v); } else { let _ = self.post(&v).1.recv_timeout(Duration::from_secs(10)); }
    }

    /// Send one message over HTTP. Answers and the server's session id come back on channels.
    #[allow(clippy::type_complexity)]
    fn post(&self, v: &Value) -> (mpsc::Receiver<String>, mpsc::Receiver<Result<Value, Fault>>) {
        let ((stx, srx), (tx, rx)) = (mpsc::channel(), mpsc::channel());
        let Wire::Http { url, headers, session } = &self.wire else { return (srx, rx) };
        let mut r = api::agent().post(url).set("content-type", "application/json").set("accept", "application/json, text/event-stream");
        for (k, v) in headers { r = r.set(k, v); }
        if v["method"] != "initialize" { r = r.set("mcp-protocol-version", &self.version); }
        if self.modern {
            r = r.set("mcp-method", v["method"].as_str().unwrap_or(""));
            if let Some(n) = v["params"]["name"].as_str() { r = r.set("mcp-name", n); }
        }
        if let Some(s) = session { r = r.set("mcp-session-id", s); }
        let body = v.to_string();
        std::thread::spawn(move || {
            let r = match r.send_string(&body) {
                Ok(r) if r.status() < 300 => r,
                Ok(r) => { let _ = tx.send(Err(dead(format!("The address moved to {}.", r.header("location").unwrap_or("somewhere else"))))); return }
                Err(ureq::Error::Status(code, r)) => {
                    let t = r.into_string().unwrap_or_default();
                    let _ = tx.send(match serde_json::from_str::<Value>(&t) {
                        Ok(v) if v["error"]["code"].is_i64() => Ok(v),
                        _ if matches!(code, 401 | 403) => Err(dead("It didn't accept the sign-in. Remove it and add it again with a token from its maker's site.")),
                        _ => Err(Fault { code: code as i64, msg: format!("It answered with error {code}."), dead: code >= 500 }),
                    });
                    return
                }
                Err(e) => { let _ = tx.send(Err(dead(format!("Couldn't reach it: {}", match &e { ureq::Error::Transport(t) => t.message().unwrap_or("no connection").to_string(), _ => String::new() })))); return }
            };
            if let Some(s) = r.header("mcp-session-id") { let _ = stx.send(s.into()); }
            let sse = r.content_type() == "text/event-stream";
            let body = BufReader::new(r.into_reader().take(50_000_000));
            if !sse { if let Ok(v) = serde_json::from_reader(body) { let _ = tx.send(Ok(v)); } return }
            let mut data = String::new();
            for l in body.lines().map_while(Result::ok) {
                if let Some(d) = l.strip_prefix("data:") { data += d.trim_start(); data.push('\n') }
                else if l.is_empty() && !data.is_empty() { if let Ok(v) = serde_json::from_str(&data) { if tx.send(Ok(v)).is_err() { return } } data.clear() }
            }
        });
        (srx, rx)
    }

    fn rpc(&mut self, method: &str, mut params: Value, secs: u64, stopped: &dyn Fn() -> bool) -> Result<Value, Fault> {
        self.next += 1;
        let id = self.next;
        if self.modern {
            params["_meta"] = json!({"io.modelcontextprotocol/protocolVersion": NEW, "io.modelcontextprotocol/clientCapabilities": {},
                "io.modelcontextprotocol/clientInfo": {"name": "UnrealBreaks", "version": env!("CARGO_PKG_VERSION")}});
        }
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let http = matches!(self.wire, Wire::Http { .. }).then(|| self.post(&msg));
        if http.is_none() { self.write(&msg)? }
        let t0 = Instant::now();
        loop {
            if stopped() || t0.elapsed().as_secs() >= secs {
                if http.is_none() { self.notify("notifications/cancelled", json!({"requestId": id})) }
                return Err(Fault { code: 0, msg: if stopped() { "Stopped by the user.".into() } else { format!("No answer after {secs} seconds.") }, dead: false })
            }
            let wait = Duration::from_millis(50);
            let got = match (&http, &self.wire) {
                (Some((_, rx)), _) => match rx.recv_timeout(wait) { Ok(r) => Some(r?), Err(mpsc::RecvTimeoutError::Timeout) => None, Err(_) => return Err(dead("It closed the connection without an answer.")) },
                (_, Wire::Pipe { rx, err, .. }) => match rx.recv_timeout(wait) {
                    Ok(v) => Some(v), Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(_) => { std::thread::sleep(wait); let e = err.lock().unwrap(); return Err(dead(format!("It stopped running.\n{}", tools::clip(e.trim(), 600)).trim().to_string())) }
                },
                _ => None,
            };
            let Some(v) = got else { continue };
            if v["method"].is_string() {
                // the server asks something: this app offers nothing but a sign of life
                if !v["id"].is_null() && http.is_none() {
                    let r = if v["method"] == "ping" { json!({"jsonrpc": "2.0", "id": v["id"], "result": {}}) } else { json!({"jsonrpc": "2.0", "id": v["id"], "error": {"code": -32601, "message": "Not supported"}}) };
                    self.write(&r)?;
                }
                continue
            }
            // an error for a request the server couldn't read has no id
            if v["id"] != id && !(v["id"].is_null() && http.is_some()) { continue }
            if let (Some((srx, _)), Wire::Http { session, .. }) = (&http, &mut self.wire) { if !self.modern { if let Ok(s) = srx.try_recv() { *session = Some(s) } } }
            if v["error"].is_object() { return Err(Fault { code: v["error"]["code"].as_i64().unwrap_or(0), msg: tools::clip(v["error"]["message"].as_str().unwrap_or("It reported an error."), 1000), dead: false }) }
            return Ok(v["result"].clone())
        }
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        let Wire::Pipe { child, stdin, .. } = &mut self.wire else { return };
        *stdin = None; // the polite way to end it
        for _ in 0..10 { if let Ok(Some(_)) = child.try_wait() { return } std::thread::sleep(Duration::from_millis(30)); }
        tools::kill_tree(child.id());
        let _ = child.wait();
    }
}

#[derive(Clone)]
pub struct Tool {
    /// what the AI calls it: server and tool
    pub name: String,
    real: String,
    pub title: String,
    pub plugin: String,
    pub description: String,
    pub schema: Value,
    /// the server says it changes nothing
    pub reads: bool,
    server: String,
}

struct Live { server: Server, client: Option<Client>, tools: Vec<Tool>, error: Option<String>, tried: Option<Instant> }
impl Live {
    fn ensure(&mut self, stopped: &dyn Fn() -> bool) -> Result<&mut Client, String> {
        if self.client.is_none() {
            self.tried = Some(Instant::now());
            match Client::connect(&self.server, stopped).and_then(|mut c| { let t = list(&mut c, &self.server, stopped)?; Ok((c, t)) }) {
                Ok((c, t)) => { (self.client, self.tools, self.error) = (Some(c), t, None) }
                Err(e) => { self.tools.clear(); self.error = Some(e.clone()); return Err(e) }
            }
        }
        Ok(self.client.as_mut().unwrap())
    }
}

fn list(c: &mut Client, s: &Server, stopped: &dyn Fn() -> bool) -> Result<Vec<Tool>, String> {
    let (mut out, mut cursor) = (vec![], Value::Null);
    for _ in 0..50 {
        let r = match c.rpc("tools/list", if cursor.is_null() { json!({}) } else { json!({"cursor": cursor}) }, 30, stopped) {
            Ok(r) => r,
            Err(e) if e.code == -32601 => break, // a server without tools
            Err(e) => return Err(e.msg),
        };
        for t in r["tools"].as_array().into_iter().flatten() {
            let Some(real) = t["name"].as_str() else { continue };
            let name: String = format!("{}__{real}", s.name).chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect();
            let mut schema = if t["inputSchema"].is_object() { t["inputSchema"].clone() } else { json!({"type": "object"}) };
            if schema["properties"].is_null() { schema["properties"] = Value::Object(Map::new()); } // OpenAI wants it even when it's empty
            out.push(Tool { name: name.chars().take(64).collect(), real: real.into(), title: t["title"].as_str().or(t["annotations"]["title"].as_str()).unwrap_or(real).into(), plugin: s.plugin.clone(),
                description: tools::clip(t["description"].as_str().unwrap_or(""), 2000), schema, reads: t["annotations"]["readOnlyHint"] == true, server: key(s) });
        }
        cursor = r["nextCursor"].clone();
        if cursor.is_null() { break }
    }
    Ok(out)
}
fn key(s: &Server) -> String { format!("{}/{}", s.plugin, s.name) }

/// Running servers, shared by every chat. shortcut: one call at a time per server, split per chat if people run many at once.
#[derive(Default)]
pub struct Pool(Mutex<HashMap<String, Arc<Mutex<Live>>>>);
impl Pool {
    /// Start the servers of plugins that are on and end the others. Returns their tools, and problems that are new.
    pub fn tools(&self, cfg: &Config, stopped: &(dyn Fn() -> bool + Sync)) -> (Vec<Tool>, Vec<String>) {
        let want: Vec<Server> = plugins(cfg).into_iter().filter(|p| p.on).flat_map(|p| p.servers).collect();
        let lives: Vec<_> = {
            let mut m = self.0.lock().unwrap();
            m.retain(|k, l| want.iter().any(|s| key(s) == *k && l.try_lock().map_or(true, |l| l.server == *s)));
            want.iter().map(|s| m.entry(key(s)).or_insert_with(|| Arc::new(Mutex::new(Live { server: s.clone(), client: None, tools: vec![], error: None, tried: None }))).clone()).collect()
        };
        let mut problems = vec![];
        std::thread::scope(|sc| {
            let hs: Vec<_> = lives.iter().map(|l| sc.spawn(move || {
                let mut l = l.lock().unwrap();
                // don't hold up every message for a server that is down
                if l.client.is_none() && l.tried.is_some_and(|t| t.elapsed().as_secs() < 60) && l.error.is_some() { return None }
                let name = l.server.plugin.clone();
                l.ensure(stopped).err().map(|e| format!("The plugin {name} isn't available. {e}"))
            })).collect();
            problems.extend(hs.into_iter().filter_map(|h| h.join().ok().flatten()));
        });
        let mut out: Vec<Tool> = vec![];
        for l in &lives { for t in &l.lock().unwrap().tools { if !out.iter().any(|x| x.name == t.name) { out.push(t.clone()) } } }
        out.truncate(110); // shortcut: OpenAI takes 128 tools at most, pick by task if people hit it
        (out, if stopped() { vec![] } else { problems })
    }
    pub fn call(&self, t: &Tool, args: &Value, stopped: &dyn Fn() -> bool) -> Result<String, String> {
        let live = self.0.lock().unwrap().get(&t.server).cloned().ok_or("This plugin was turned off.")?;
        let mut l = live.lock().unwrap();
        let r = l.ensure(stopped)?.rpc("tools/call", json!({"name": t.real, "arguments": args}), 600, stopped);
        let v = match r {
            Ok(v) => v,
            Err(e) => { if e.dead || e.code == 404 { l.client = None; } return Err(e.msg) }
        };
        if v["resultType"] == "input_required" { return Err("This tool wants to ask the user something in a way this app doesn't support yet.".into()) }
        let mut s = String::new();
        for c in v["content"].as_array().into_iter().flatten() {
            let part = match c["type"].as_str().unwrap_or("") {
                "text" => c["text"].as_str().unwrap_or("").to_string(),
                "resource" => c["resource"]["text"].as_str().map(String::from).unwrap_or_else(|| format!("[file {}]", c["resource"]["uri"].as_str().unwrap_or(""))),
                "resource_link" => format!("[{}]", c["uri"].as_str().unwrap_or("link")),
                k => format!("[{k}, not shown]"),
            };
            if !s.is_empty() { s.push('\n') }
            s += &part;
        }
        if s.is_empty() && !v["structuredContent"].is_null() { s = v["structuredContent"].to_string() }
        let s = tools::clip(&s, 60_000);
        if v["isError"] == true { Err(s) } else { Ok(if s.is_empty() { "Done, no output.".into() } else { s }) }
    }
    /// For the settings: plugin name to (tools, problem).
    pub fn status(&self) -> HashMap<String, (usize, Option<String>)> {
        let mut m = HashMap::<String, (usize, Option<String>)>::new();
        for l in self.0.lock().unwrap().values() {
            // busy with a call, so it works
            let Ok(l) = l.try_lock() else { continue };
            let x = m.entry(l.server.plugin.clone()).or_default();
            x.0 += l.tools.len();
            if l.error.is_some() { x.1 = l.error.clone() }
        }
        m
    }
    /// Forget a server that failed, so the next try is right away.
    pub fn retry(&self, plugin: &str) { self.0.lock().unwrap().retain(|k, l| !k.starts_with(&format!("{plugin}/")) || l.try_lock().map_or(true, |l| l.client.is_some())) }
    pub fn close(&self) { self.0.lock().unwrap().clear() }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_what_people_write_at_the_top_of_a_skill() {
        let (m, b) = front("---\r\nname: pdf\r\ndescription: >\r\n  Works with\r\n  PDF files.\r\nlicense: \"MIT\"\r\n---\r\n\r\n# Do it\r\n");
        assert_eq!((m["name"].as_str(), m["description"].as_str(), m["license"].as_str(), b.trim()), ("pdf", "Works with PDF files.", "MIT", "# Do it"));
        assert_eq!(front("# Just text").1, "# Just text");
    }
    #[test]
    fn splits_commands_and_fills_in_names() {
        assert_eq!(words(r#"npx -y "C:\My Files\x" ''"#), ["npx", "-y", r"C:\My Files\x", ""]);
        let r = Path::new("/p");
        assert_eq!(fill("${CLAUDE_PLUGIN_ROOT}/a ${UB_NOT_SET:-b}", r).unwrap(), "/p/a b");
        assert!(fill("${UB_NOT_SET}", r).unwrap_err().contains("UB_NOT_SET"));
    }
    #[test]
    fn refuses_addresses_outside_a_repository() {
        for bad in ["http://x.example/a", "file:///etc", "https://github.com/a/b/tree/main/../../x"] { assert!(add_git(bad).is_err(), "{bad}"); }
    }
}

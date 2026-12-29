//! Runs a turn: sends the conversation, carries out tool calls with the user's permission, and reports each step as an event.
//! The window and the terminal are both just listeners.
use crate::{agents, api::{self, Call, Delta, File, Msg}, config::{self, Config, Connection, Kind, Model}, plugins::{self, Skill, Tool}, tools::{self, Need, Spec}};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::{HashMap, HashSet}, fs, path::{Path, PathBuf}, sync::{atomic::{AtomicBool, Ordering::SeqCst}, mpsc, Arc, Mutex}, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};

pub type Sink = Arc<dyn Fn(Value) + Send + Sync>;
const MAX_STEPS: usize = 150;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Chat {
    pub id: String,
    pub title: String,
    /// the project
    pub folder: Option<String>,
    /// for a chat without a project: its own folder in outputs/, made when a reply needs it
    pub out: Option<String>,
    pub updated: u64,
    /// fixed when the chat starts: models that sign their thinking refuse a changed beginning
    pub system: String,
    pub msgs: Vec<Msg>,
    /// what the screen shows, replayed when the chat is opened again
    pub events: Vec<Value>,
    /// sessions of installed agents, and how many of `msgs` each has seen
    pub agents: HashMap<String, (String, usize)>,
    pub tokens: u64,
    /// files the last reply changed, so it can be undone
    pub undo: Vec<Change>,
    /// tell the model with the next message that its changes were undone
    pub undone: bool,
}

/// A file before and after a reply. `before` is None if the file was new.
#[derive(Clone, Serialize, Deserialize)]
pub struct Change { pub path: PathBuf, pub before: Option<String>, pub after: String }

/// What the list of chats needs. Title and pin live only here, so they can change while a reply is running.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Meta { pub id: String, pub title: String, pub folder: Option<String>, pub updated: u64, pub pinned: bool }

pub fn now() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() }
pub fn new_id() -> String { format!("{:x}", SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos()) }
fn chats() -> PathBuf { config::home().join("chats") }
fn chat_path(id: &str, ext: &str) -> Result<PathBuf, String> {
    if id.is_empty() || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_alphanumeric()) { return Err("Bad chat id.".into()); }
    Ok(chats().join(format!("{id}.{ext}")))
}
impl Chat {
    pub fn load(id: &str) -> Result<Chat, String> {
        let t = fs::read_to_string(chat_path(id, "json")?).map_err(|e| format!("Couldn't open this chat: {e}"))?;
        let mut c: Chat = serde_json::from_str(&t).map_err(|e| format!("This chat's file is damaged: {e}"))?;
        if let Some(m) = meta(id) { c.title = m.title }
        Ok(c)
    }
    /// The folder this chat's tools work in.
    pub fn root(&self) -> Option<PathBuf> { self.folder.as_ref().or(self.out.as_ref()).map(PathBuf::from) }
    fn save(&mut self) -> Result<(), String> {
        self.updated = now();
        config::write_atomic(&chat_path(&self.id, "json")?, &serde_json::to_string(self).unwrap()).map_err(|e| format!("Couldn't save this chat: {e}"))?;
        let _l = META.lock().unwrap();
        let m = meta(&self.id).unwrap_or_else(|| Meta { id: self.id.clone(), title: self.title.clone(), folder: self.folder.clone(), ..Default::default() });
        save_meta(&Meta { updated: self.updated, ..m })
    }
    pub fn markdown(&self) -> String {
        let mut s = format!("# {}\n", self.title);
        let mut reply = false;
        for e in &self.events {
            let t = e["s"].as_str().unwrap_or("");
            match e["t"].as_str().unwrap_or("") {
                "user" => { s += &format!("\n## You\n\n{}\n", e["text"].as_str().unwrap_or("")); reply = false }
                "text" => { if !reply { s += "\n## AI\n\n"; reply = true } s += t }
                "tool" => { let what = ["path", "cmd", "query", "question", "name"].iter().find_map(|k| e[*k].as_str()); if let Some(w) = what { s += &format!("\n\n- *{}*: `{}`\n\n", e["kind"].as_str().unwrap_or(""), w.replace('`', "'").replace('\n', " ")); } }
                "error" => s += &format!("\n\n> {}\n", t.replace('\n', "\n> ")),
                _ => {}
            }
        }
        s
    }
}

static META: Mutex<()> = Mutex::new(());
fn meta(id: &str) -> Option<Meta> { serde_json::from_str(&fs::read_to_string(chat_path(id, "meta").ok()?).ok()?).ok() }
fn save_meta(m: &Meta) -> Result<(), String> {
    config::write_atomic(&chat_path(&m.id, "meta")?, &serde_json::to_string(m).unwrap()).map_err(|e| format!("Couldn't save this chat: {e}"))
}
/// Rename or pin a chat.
pub fn change_meta(id: &str, f: impl FnOnce(&mut Meta)) -> Result<(), String> {
    let _l = META.lock().unwrap();
    let mut m = meta(id).ok_or("That chat is gone.")?;
    f(&mut m);
    if m.title.trim().is_empty() { return Err("Give the chat a name.".into()) }
    save_meta(&m)
}

/// Chats whose title or messages contain `q`.
pub fn search(q: &str) -> Vec<String> {
    let q = q.trim().to_lowercase();
    list_chats().into_iter().filter(|m| m.title.to_lowercase().contains(&q) || Chat::load(&m.id).is_ok_and(|c| c.msgs.iter().any(|m| match m {
        Msg::User { text, .. } | Msg::Assistant { text, .. } => text.to_lowercase().contains(&q), _ => false,
    }))).map(|m| m.id).collect()
}

/// Newest first.
pub fn list_chats() -> Vec<Meta> {
    let mut v: Vec<Meta> = fs::read_dir(chats()).into_iter().flatten().flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "meta"))
        .filter_map(|e| serde_json::from_str(&fs::read_to_string(e.path()).ok()?).ok()).collect();
    v.sort_by_key(|m| std::cmp::Reverse(m.updated));
    v
}

#[derive(Clone, Copy, PartialEq)]
pub enum Answer { Yes, Always, No }

/// One reply in progress.
pub struct Run {
    pub chat: String,
    pub plan: bool,
    stop: AtomicBool,
    events: Mutex<Vec<Value>>,
    waiting: Mutex<HashMap<String, mpsc::Sender<Answer>>>,
    changes: Mutex<Vec<Change>>,
    /// kinds of action the user allowed for the whole chat
    allowed: Arc<Mutex<HashSet<String>>>,
    cfg: Arc<Mutex<Config>>,
    all: bool,
    sink: Sink,
}
impl Run {
    pub fn stopped(&self) -> bool { self.stop.load(SeqCst) }
    pub fn emit(&self, mut e: Value) {
        e["chat"] = json!(self.chat);
        // the lock is held while sending, so a screen that opens mid-reply gets every event once
        let mut evs = self.events.lock().unwrap();
        let t = e["t"].as_str().unwrap_or("").to_string();
        match evs.last_mut() {
            _ if t == "draft" => {}
            Some(l) if matches!(t.as_str(), "text" | "think" | "out") && l["t"] == e["t"] && l["id"] == e["id"] => l["s"] = json!(format!("{}{}", l["s"].as_str().unwrap_or(""), e["s"].as_str().unwrap_or(""))),
            _ => {
                if t == "done_tool" { evs.retain(|x| !(x["t"] == "out" && x["id"] == e["id"])) }
                evs.push(e.clone())
            }
        }
        (self.sink)(e);
    }
    pub fn text(&self, s: &str) { self.emit(json!({"t": "text", "s": s})) }
    pub fn think(&self, s: &str) { if !s.is_empty() { self.emit(json!({"t": "think", "s": s})) } }
    pub fn done_tool(&self, id: &str, ok: bool, out: &str) { self.emit(json!({"t": "done_tool", "id": id, "ok": ok, "out": tools::clip(out, 6000)})) }

    /// Ask the user, unless they already said yes to this kind of action. `kind`: "edit", "run", "web", "outside", or "plugin:" and a tool.
    pub fn ask(&self, id: &str, kind: &str) -> bool {
        let mode = if self.all { "all".into() } else { self.cfg.lock().unwrap().approval.clone() };
        if mode == "all" || (mode == "edits" && kind == "edit") || self.allowed.lock().unwrap().contains(kind) { return true; }
        let (tx, rx) = mpsc::channel();
        self.waiting.lock().unwrap().insert(id.into(), tx);
        self.emit(json!({"t": "ask", "id": id, "kind": kind}));
        let a = loop {
            if self.stopped() { break Answer::No }
            match rx.recv_timeout(Duration::from_millis(50)) { Ok(a) => break a, Err(mpsc::RecvTimeoutError::Timeout) => {} Err(_) => break Answer::No }
        };
        self.waiting.lock().unwrap().remove(id);
        if a == Answer::Always && kind != "outside" { self.allowed.lock().unwrap().insert(kind.into()); }
        self.emit(json!({"t": "answer", "id": id, "yes": a != Answer::No}));
        a != Answer::No
    }
}

pub struct Engine {
    pub cfg: Arc<Mutex<Config>>,
    runs: Mutex<HashMap<String, Arc<Run>>>,
    allowed: Mutex<HashMap<String, Arc<Mutex<HashSet<String>>>>>,
    /// allow everything until this program ends (ub --yes)
    pub all: AtomicBool,
    pub pool: plugins::Pool,
    sink: Sink,
}

impl Engine {
    pub fn new(sink: Sink) -> Result<Arc<Engine>, String> {
        config::ensure_home().map_err(|e| format!("Couldn't create {}: {e}", config::home().display()))?;
        Ok(Arc::new(Engine { cfg: Arc::new(Mutex::new(Config::load()?)), runs: Default::default(), allowed: Default::default(), all: AtomicBool::new(false), pool: Default::default(), sink }))
    }
    /// Change and save the settings.
    pub fn change<T>(&self, f: impl FnOnce(&mut Config) -> Result<T, String>) -> Result<T, String> {
        let mut cfg = self.cfg.lock().unwrap();
        let (c, r) = Config::change(f)?;
        *cfg = c;
        Ok(r)
    }
    /// Pick up changes another window or terminal saved.
    pub fn reload(&self) { if let Ok(c) = Config::load() { *self.cfg.lock().unwrap() = c } }
    pub fn running(&self) -> Vec<String> { self.runs.lock().unwrap().keys().cloned().collect() }
    pub fn stop(&self, chat: &str) { if let Some(r) = self.runs.lock().unwrap().get(chat) { r.stop.store(true, SeqCst) } }
    pub fn stop_all(&self) { for r in self.runs.lock().unwrap().values() { r.stop.store(true, SeqCst) } }
    pub fn answer(&self, chat: &str, id: &str, a: Answer) {
        if let Some(r) = self.runs.lock().unwrap().get(chat) { if let Some(tx) = r.waiting.lock().unwrap().get(id) { let _ = tx.send(a); } }
    }
    pub fn delete(&self, id: &str) -> Result<(), String> {
        if self.runs.lock().unwrap().contains_key(id) { return Err("Stop the reply before deleting this chat.".into()); }
        for ext in ["json", "meta"] {
            match fs::remove_file(chat_path(id, ext)?) { Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("Couldn't delete the chat: {e}")), _ => {} }
        }
        Ok(())
    }
    /// Put back the files the last reply changed. Files changed again since then are left alone. Returns what happened.
    pub fn undo(&self, id: &str) -> Result<String, String> {
        let runs = self.runs.lock().unwrap();
        if runs.contains_key(id) { return Err("Stop the reply first.".into()); }
        let mut chat = Chat::load(id)?;
        if chat.undo.is_empty() { return Err("There is nothing to undo.".into()); }
        let (mut back, mut kept) = (0, vec![]);
        for c in chat.undo.drain(..).rev() {
            let same = fs::read_to_string(&c.path).is_ok_and(|t| t == c.after);
            let done = same && match &c.before { Some(t) => fs::write(&c.path, t).is_ok(), None => fs::remove_file(&c.path).is_ok() };
            if done { back += 1 } else { kept.push(c.path.file_name().unwrap_or_default().to_string_lossy().into_owned()) }
        }
        chat.undone = back > 0;
        let mut s = format!("Undid the changes to {back} file{}.", if back == 1 { "" } else { "s" });
        if !kept.is_empty() { s += &format!(" Left alone, because they changed since: {}.", kept.join(", ")); }
        chat.events.push(json!({"t": "undone", "s": s}));
        chat.save()?;
        Ok(s)
    }
    /// A new chat that starts as a copy of this one, without its last `drop` messages from the user and what followed them.
    pub fn branch(&self, id: &str, drop: usize) -> Result<String, String> {
        if self.runs.lock().unwrap().contains_key(id) { return Err("Stop the reply first.".into()); }
        let mut c = Chat::load(id)?;
        if drop > 0 {
            // counted from the end, because a long chat's beginning may have been shortened into notes
            let at = |users: Vec<usize>| users.len().checked_sub(drop).map(|i| users[i]).filter(|i| *i > 0);
            let m = at(c.msgs.iter().enumerate().filter(|(_, m)| matches!(m, Msg::User { .. })).map(|x| x.0).collect());
            let e = at(c.events.iter().enumerate().filter(|(_, e)| e["t"] == "user").map(|x| x.0).collect());
            let (Some(m), Some(e)) = (m, e) else { return Err("That part of the chat was shortened into notes, so it can't be branched any more.".into()) };
            c.msgs.truncate(m);
            c.events.truncate(e);
        }
        c.id = new_id();
        c.title = format!("{} (branch)", c.title.trim_end_matches(" (branch)"));
        (c.agents, c.undo, c.undone) = Default::default(); // an account's own session can't be cut, so it gets the text instead
        c.save()?;
        Ok(c.id)
    }
    /// Send a chat's whole history to the listener, in order with anything still being written.
    pub fn open(&self, id: &str) -> Result<(), String> {
        let runs = self.runs.lock().unwrap();
        let c = Chat::load(id)?;
        let mut v = json!({"t": "chat", "chat": id, "title": c.title, "folder": c.folder, "out": c.out, "undo": c.undo.len(), "tokens": c.tokens, "events": c.events, "running": false});
        match runs.get(id) {
            Some(r) => {
                let evs = r.events.lock().unwrap();
                v["events"].as_array_mut().unwrap().extend(evs.iter().cloned());
                v["running"] = json!(true);
                (self.sink)(v);
            }
            None => (self.sink)(v),
        }
        Ok(())
    }

    /// Start a reply. With `retry`, the last user message is answered again, reworded if `text` isn't empty.
    pub fn send(self: &Arc<Self>, id: &str, folder: Option<String>, text: &str, files: Vec<File>, plan: bool, retry: bool) -> Result<std::thread::JoinHandle<()>, String> {
        let cfg = self.cfg.lock().unwrap().clone();
        let (conn, model) = cfg.current().ok_or("Connect an AI and pick a model first.")?;
        let mut runs = self.runs.lock().unwrap();
        if runs.contains_key(id) { return Err("This chat is still answering.".into()); }
        let mut chat = if chat_path(id, "json")?.exists() { Chat::load(id)? } else {
            if folder.as_ref().is_some_and(|f| !Path::new(f).is_dir()) { return Err("That folder no longer exists. Pick another one.".into()); }
            let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("New chat").trim();
            let title = if line.chars().count() > 60 { line.chars().take(58).collect::<String>() + "…" } else { line.into() };
            let out = (folder.is_none() && cfg.outputs).then(|| {
                let words = config::safe_name(&title.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect::<String>().split_whitespace().take(6).collect::<Vec<_>>().join("-"));
                config::home().join("outputs").join(format!("{}-{}", words.unwrap_or("chat".into()), &id[id.len().saturating_sub(4)..])).to_string_lossy().into_owned()
            });
            Chat { id: id.into(), title, system: system(&cfg, folder.as_deref(), out.as_deref()), folder, out, ..Default::default() }
        };
        let typed = text;
        let text = &plugins::expand(typed, &plugins::skills(&cfg, chat.folder.as_deref().map(Path::new)))?;
        if retry {
            let at = chat.msgs.iter().rposition(|m| matches!(m, Msg::User { .. })).ok_or("There is nothing to run again.")?;
            chat.msgs.truncate(at + 1);
            let at = chat.events.iter().rposition(|e| e["t"] == "user").unwrap_or(0);
            chat.events.truncate(at + 1);
            if !text.trim().is_empty() {
                if let Some(Msg::User { text: t, .. }) = chat.msgs.last_mut() { *t = text.into() }
                chat.events[at]["text"] = json!(typed);
            }
        } else {
            let names: Vec<_> = files.iter().map(|f| f.name.clone()).collect();
            chat.events.push(json!({"t": "user", "text": typed, "files": names}));
            let note = if std::mem::take(&mut chat.undone) { "(I undid the file changes from your last reply.)\n\n" } else { "" };
            chat.msgs.push(Msg::User { text: format!("{note}{text}"), files });
        }
        chat.undo.clear();
        chat.save()?;
        let run = Arc::new(Run {
            chat: id.into(), plan, stop: AtomicBool::new(false), events: Default::default(), waiting: Default::default(), changes: Default::default(), all: self.all.load(SeqCst),
            allowed: self.allowed.lock().unwrap().entry(id.into()).or_default().clone(), cfg: self.cfg.clone(), sink: self.sink.clone(),
        });
        runs.insert(id.into(), run.clone());
        drop(runs);
        let me = self.clone();
        Ok(std::thread::spawn(move || {
            let t0 = Instant::now();
            if let Some(o) = &chat.out { let _ = fs::create_dir_all(o); }
            let res = if conn.kind.is_agent() { agent_turn(&run, &mut chat, &conn, &model, &cfg) } else { api_turn(&run, &mut chat, &conn, &model, &cfg, &me.pool) };
            if let Err(e) = res { if !run.stopped() { run.emit(json!({"t": "error", "s": e})) } }
            if let Some(o) = &chat.out { let _ = fs::remove_dir(o); } // only works if nothing was put in it
            chat.undo = std::mem::take(&mut run.changes.lock().unwrap());
            run.emit(json!({"t": "done", "secs": (t0.elapsed().as_secs_f64() * 10.0).round() / 10.0, "stopped": run.stopped(), "undo": chat.undo.len()}));
            let mut runs = me.runs.lock().unwrap();
            chat.events.append(&mut run.events.lock().unwrap());
            let saved = chat.save();
            runs.remove(&chat.id);
            drop(runs);
            (me.sink)(json!({"t": "idle", "chat": chat.id, "error": saved.err()}));
        }))
    }
}

fn system(cfg: &Config, folder: Option<&str>, out: Option<&str>) -> String {
    let mut s = String::from("You are an assistant inside UnrealBreaks, a desktop and terminal app. Write replies in Markdown and keep them as short as the task allows.");
    if let Some(f) = folder {
        s += &format!("\n\nYou are working in the project folder {f} on {}. Look at the real files before you answer questions about them or change them. \
Make the smallest change that fully does the job, and check it by running something when you can. \
The user sees every tool call, and approves edits and commands. When there are two or more sensible approaches and the choice matters, call weigh_options before you act. \
A message that ends with [Plan mode] means: look around and propose, but don't edit files or run commands.", std::env::consts::OS);
    }
    if let Some(o) = out {
        s += &format!("\n\nNo project is open. When the user asks for a file, or the result is best as one, put it in this chat's own folder, {o} on {}, using relative paths. \
Otherwise just answer, without tools. The user approves edits and commands.", std::env::consts::OS);
    }
    let own = if cfg.instructions_on { config::instructions(&config::home()) } else { String::new() };
    if !own.is_empty() { s += &format!("\n\nThe user's own instructions:\n{}", tools::clip(&own, 32_000)); }
    let project = folder.map(|f| config::instructions(Path::new(f))).unwrap_or_default();
    if !project.is_empty() { s += &format!("\n\nThis project's instructions, from its AGENTS.md:\n{}", tools::clip(&project, 32_000)); }
    s
}

fn view(root: &Path, c: &Call) -> Value {
    let a = &c.args;
    let mut v = match c.name.as_str() {
        "read_file" => json!({"kind": "read", "path": a["path"]}),
        "list_files" => json!({"kind": "list", "path": a["path"].as_str().unwrap_or("."), "pattern": a["pattern"]}),
        "search_files" => json!({"kind": "search", "query": a["text"]}),
        "write_file" | "edit_file" => match tools::planned(root, &c.name, a) {
            Ok((_, old, new)) => json!({"kind": "edit", "path": a["path"], "new": old.is_empty(), "diff": tools::diff(&old, &new)}),
            Err(_) => json!({"kind": "edit", "path": a["path"]}),
        },
        "run_command" => json!({"kind": "run", "cmd": a["command"]}),
        "read_page" => json!({"kind": "web", "path": a["url"]}),
        "weigh_options" => json!({"kind": "weigh", "question": a["question"], "options": a["options"], "choice": a["choice"], "reason": a["reason"]}),
        n => json!({"kind": "other", "name": n}),
    };
    v["t"] = json!("tool");
    v["id"] = json!(c.id);
    v
}

/// What the AI can use in this reply besides the built-in tools.
struct Kit<'a> { pool: &'a plugins::Pool, skills: Vec<Skill>, tools: Vec<Tool> }

fn call_tool(run: &Run, root: Option<&Path>, kit: &Kit, c: &Call) -> (bool, String) {
    if c.name == "use_skill" {
        let name = c.args["name"].as_str().unwrap_or("");
        run.emit(json!({"t": "tool", "id": c.id, "kind": "skill", "name": name}));
        let r = kit.skills.iter().find(|s| s.name.eq_ignore_ascii_case(name)).ok_or(format!("There is no skill called {name}.")).and_then(|s| s.text(""));
        run.done_tool(&c.id, r.is_ok(), r.as_ref().err().map_or("", |e| e));
        return match r { Ok(t) => (true, t), Err(e) => (false, e) };
    }
    if let Some(t) = kit.tools.iter().find(|t| t.name == c.name) {
        let args = if c.args.as_object().is_some_and(|a| !a.is_empty()) { tools::clip(&serde_json::to_string_pretty(&c.args).unwrap(), 2000) } else { String::new() };
        run.emit(json!({"t": "tool", "id": c.id, "kind": "plugin", "name": t.title, "plugin": t.plugin, "detail": args}));
        let r = if !c.args.is_object() { Err("The arguments were not valid JSON. Send the call again.".into()) }
            else if run.plan && !t.reads { Err("Plan mode is on, so tools that may change something can't be used. Describe the change instead.".into()) }
            // the server's own word that a tool only reads isn't proof, so it still asks
            else if !run.ask(&c.id, &format!("plugin:{}", t.name)) { Err("The user said no to this. Ask what they'd like instead, or continue without it.".into()) }
            else { kit.pool.call(t, &c.args, &|| run.stopped()) };
        let (ok, out) = match r { Ok(o) => (true, o), Err(e) => (false, e) };
        run.done_tool(&c.id, ok, &out);
        return (ok, out);
    }
    let Some(root) = root else { return (false, "No project folder is open in this chat.".into()) };
    if let Err(e) = tools::validate(&c.name, &c.args) {
        run.emit(json!({"t": "tool", "id": c.id, "kind": "other", "name": c.name}));
        run.done_tool(&c.id, false, &e);
        return (false, e);
    }
    run.emit(view(root, c));
    let need = tools::need(root, &c.name, &c.args);
    let writes = matches!(c.name.as_str(), "write_file" | "edit_file" | "run_command");
    let r = if run.plan && writes { Err("Plan mode is on, so nothing can be changed or run. Describe the change instead.".into()) }
        // don't ask about an edit that can't work
        else if let Some(e) = matches!(c.name.as_str(), "write_file" | "edit_file").then(|| tools::planned(root, &c.name, &c.args).err()).flatten() { Err(e) }
        else if match need { Need::Nothing => true, Need::Edit => run.ask(&c.id, "edit"), Need::Run => run.ask(&c.id, "run"), Need::Outside => run.ask(&c.id, "outside"), Need::Web => run.ask(&c.id, "web") } {
            let cx = tools::Ctx { root, stopped: &|| run.stopped(), output: &|s| run.emit(json!({"t": "out", "id": c.id, "s": s})) };
            let plan = matches!(c.name.as_str(), "write_file" | "edit_file").then(|| tools::planned(root, &c.name, &c.args).ok()).flatten().map(|(p, old, new)| (p.exists(), p, old, new));
            let r = tools::run(&cx, &c.name, &c.args);
            if let (Ok(_), Some((existed, path, old, after))) = (&r, plan) {
                let mut ch = run.changes.lock().unwrap();
                match ch.iter_mut().find(|x| x.path == path) { Some(x) => x.after = after, None => ch.push(Change { path, before: existed.then_some(old), after }) }
            }
            r
        } else { Err("The user said no to this. Ask what they'd like instead, or continue without it.".into()) };
    let (ok, out) = match r { Ok(o) => (true, o), Err(e) => (false, e) };
    let show = !ok || matches!(c.name.as_str(), "run_command" | "search_files");
    run.done_tool(&c.id, ok, if show { &out } else { "" });
    (ok, out)
}

fn api_turn(run: &Run, chat: &mut Chat, conn: &Connection, model: &Model, cfg: &Config, pool: &plugins::Pool) -> Result<(), String> {
    let key = config::key(&conn.id);
    let root = chat.root();
    if let Some(r) = &root { if !r.is_dir() { return Err(format!("The project folder {} is gone.", r.display())); } }
    let by = format!("{}|{}", conn.id, model.id);
    if run.plan { if let Some(Msg::User { text, .. }) = chat.msgs.last_mut() { if !text.ends_with("[Plan mode]") { *text += "\n\n[Plan mode]" } } }
    let (tools, problems) = pool.tools(cfg, &|| run.stopped());
    for p in problems { run.emit(json!({"t": "note", "s": p})) }
    let kit = Kit { pool, skills: plugins::skills(cfg, chat.folder.as_deref().map(Path::new)), tools };
    let specs: Vec<Spec> = root.iter().flat_map(|_| tools::specs()).chain(plugins::skill_tool(&kit.skills)).chain(kit.tools.iter().map(|t| (t.name.clone(), t.description.clone(), t.schema.clone()))).collect();
    let mut effort = model.effort(&cfg.effort);
    let (mut fresh, mut tries) = (false, 0);
    for _ in 0..MAX_STEPS {
        if run.stopped() { return Ok(()) }
        if cfg.compact && !fresh && model.context.is_some_and(|c| chat.tokens > c * 85 / 100) { condense(run, chat, conn, key.as_deref(), model)?; fresh = true; }
        let mut drawn = (Instant::now(), 0);
        let mut said = false;
        let r = api::stream(conn, key.as_deref(), model, &chat.system, &chat.msgs, &specs, effort, &|| run.stopped(), &mut |d| match d {
            Delta::Text(s) => { said = true; run.text(s) }
            Delta::Think(s) => { said = true; run.think(s) }
            Delta::Draft(n, size) => if size == 0 || drawn.0.elapsed().as_millis() > 200 || drawn.1 == 0 { drawn = (Instant::now(), size + 1); run.emit(json!({"t": "draft", "name": n, "size": size})) }
        });
        let r = match r {
            Ok(r) => r,
            Err(e) if e.too_long() && !fresh => {
                if !cfg.compact { return Err("This chat no longer fits in the model's memory. Turn on “Keep long chats going” in Settings, or start a new chat.".into()) }
                condense(run, chat, conn, key.as_deref(), model)?;
                fresh = true;
                continue;
            }
            Err(e) if e.busy() && !said && tries < 3 && e.retry_after.unwrap_or(0) <= 60 => {
                tries += 1;
                let wait = e.retry_after.unwrap_or(2 << tries).max(1);
                run.emit(json!({"t": "note", "s": format!("{} is busy. Trying again in {wait} seconds.", conn.name)}));
                let t = Instant::now();
                while t.elapsed().as_secs() < wait && !run.stopped() { std::thread::sleep(Duration::from_millis(50)) }
                continue;
            }
            Err(e) => return Err(e.explain(conn)),
        };
        (fresh, tries) = (false, 0);
        if r.no_effort {
            // remember it, so the picker stops offering this level
            let left: Vec<String> = model.levels().into_iter().filter(|l| l != effort).collect();
            effort = "";
            if let Ok((c, _)) = Config::change(|c| { if let Some(m) = c.connections.iter_mut().find(|c| c.id == conn.id).and_then(|c| c.models.iter_mut().find(|m| m.id == model.id)) { m.efforts = Some(left) } Ok(()) }) { *run.cfg.lock().unwrap() = c }
            run.emit(json!({"t": "no_effort", "s": format!("{} doesn't have this effort level, so it used its default.", model.name)}));
        }
        if r.input > 0 { chat.tokens = r.input + r.output; run.emit(json!({"t": "usage", "tokens": chat.tokens, "context": model.context})); }
        let calls = r.calls.clone();
        if !r.text.is_empty() || !calls.is_empty() { chat.msgs.push(Msg::Assistant { text: r.text.clone(), calls: r.calls, raw: r.raw, by: by.clone() }); }
        if r.refused { return Err(format!("{} declined to answer this.", model.name)); }
        if calls.is_empty() {
            if r.cut_off { return Err("The reply reached the model's length limit and was cut off. Send “continue” to go on.".into()) }
            if r.text.is_empty() && !run.stopped() { return Err("The model sent an empty reply.".into()) }
            return Ok(());
        }
        // every call gets a result, even after Stop, or the next request would be refused
        for c in &calls {
            let (ok, out) = if run.stopped() { (false, "Stopped by the user.".into()) }
                else if r.cut_off { (false, "Your reply was cut off before this call was complete. Send it again in smaller parts.".into()) }
                else { call_tool(run, root.as_deref(), &kit, c) };
            chat.msgs.push(Msg::Tool { id: c.id.clone(), name: c.name.clone(), out, ok });
        }
        let _ = chat.save();
    }
    Err(format!("Stopped after {MAX_STEPS} steps. Send “continue” to go on."))
}

fn transcript(msgs: &[Msg], per_msg: usize) -> String {
    msgs.iter().map(|m| match m {
        Msg::User { text, files } => format!("USER: {}{}\n", files.iter().map(|f| format!("[attached {}] ", f.name)).collect::<String>(), tools::clip(text, per_msg)),
        Msg::Assistant { text, calls, .. } => format!("ASSISTANT: {}{}\n", tools::clip(text, per_msg), calls.iter().map(|c| format!("\n[used {} {}]", c.name, tools::clip(&c.args.to_string(), 400))).collect::<String>()),
        Msg::Tool { name, out, .. } => format!("RESULT of {name}: {}\n", tools::clip(out, per_msg / 4)),
    }).collect()
}

/// Replace a long history with a summary, so the chat can go on.
fn condense(run: &Run, chat: &mut Chat, conn: &Connection, key: Option<&str>, model: &Model) -> Result<(), String> {
    run.emit(json!({"t": "tool", "id": "condense", "kind": "condense"}));
    let last = chat.msgs.iter().rev().find_map(|m| match m { Msg::User { text, files } => Some((text.clone(), files.clone())), _ => None }).unwrap_or_default();
    let ask = format!("Here is a conversation between a user and an assistant. Write notes that let the assistant carry on without it: what the user wants, decisions made, files and facts that matter (exact names, paths and values), what is done and what is left. Only the notes.\n\n{}",
        tools::clip(&transcript(&chat.msgs, 8000), (model.context.unwrap_or(32_000) as usize * 3 / 2).max(8_000)));
    let m = [Msg::User { text: ask, files: vec![] }];
    let r = api::stream(conn, key, model, "You write precise working notes.", &m, &[], "", &|| run.stopped(), &mut |_| {});
    let r = r.map_err(|e| e.explain(conn)).and_then(|r| if r.text.trim().is_empty() && !run.stopped() { Err("The model sent an empty summary.".into()) } else { Ok(r) });
    let r = match r { Ok(r) => r, Err(e) => { run.done_tool("condense", false, &e); return Err(format!("Couldn't shorten this chat.\n{e}")) } };
    if run.stopped() { return Ok(()) }
    chat.msgs = vec![Msg::User { text: format!("Notes on our conversation so far:\n\n{}\n\nMy latest message, in full:\n\n{}\n\nCarry on from there.", r.text.trim(), last.0), files: last.1 }];
    chat.agents.clear();
    chat.tokens = 0;
    run.done_tool("condense", true, "");
    Ok(())
}

fn agent_turn(run: &Run, chat: &mut Chat, conn: &Connection, model: &Model, cfg: &Config) -> Result<(), String> {
    let folder = chat.root().unwrap_or_else(|| config::home().join("outputs"));
    if !folder.is_dir() { return Err(format!("The project folder {} is gone.", folder.display())); }
    let at = chat.msgs.len() - 1;
    let Msg::User { text, files } = &chat.msgs[at] else { return Err("There is nothing to answer.".into()) };
    let (session, seen) = chat.agents.get(&conn.id).cloned().map(|(s, n)| (Some(s), n)).unwrap_or((None, 0));
    let mut prompt = String::new();
    if seen < at { prompt += &format!("Earlier in this conversation, with another assistant:\n\n{}\n\nNow the user says:\n\n", tools::clip(&transcript(&chat.msgs[seen..at], 8000), 60_000)); }
    if session.is_none() {
        let list: Vec<_> = plugins::skills(cfg, chat.folder.as_deref().map(Path::new)).into_iter().filter(|s| !s.manual && s.from != "project").map(|s| format!("- {}: {} ({})", s.name, s.description, s.file.display())).collect();
        if !list.is_empty() { prompt = format!("Skills I added. When a task matches one, read its file first and follow it:\n{}\n\n{prompt}", tools::clip(&list.join("\n"), 24_000)); }
        let own = if cfg.instructions_on { config::instructions(&config::home()) } else { String::new() };
        // Codex reads a project's AGENTS.md by itself, Claude Code reads CLAUDE.md
        let project = if conn.kind == Kind::ClaudeCode && chat.folder.is_some() && !folder.join("CLAUDE.md").exists() { config::instructions(&folder) } else { String::new() };
        if !project.is_empty() { prompt = format!("This project's instructions, from its AGENTS.md:\n{}\n\n{prompt}", tools::clip(&project, 32_000)); }
        if !own.is_empty() { prompt = format!("My standing instructions:\n{}\n\n{prompt}", tools::clip(&own, 32_000)); }
    }
    for f in files.iter().filter(|f| !f.mime.starts_with("image/")) { prompt += &format!("<file name=\"{}\">\n{}\n</file>\n\n", f.name, f.data); }
    prompt += text;
    let images: Vec<File> = files.iter().filter(|f| f.mime.starts_with("image/")).cloned().collect();
    let job = agents::Job { run, folder: &folder, model: if model.id == "default" { "" } else { &model.id }, effort: model.effort(&cfg.effort), session: session.as_deref(), prompt: &prompt, images: &images };
    let out = if conn.kind == Kind::ClaudeCode { agents::claude(&job) } else { agents::codex(&job) };
    // even a stopped or failed turn is remembered by the agent's own session
    if !out.text.is_empty() { chat.msgs.push(Msg::Assistant { text: out.text, calls: vec![], raw: None, by: conn.id.clone() }); }
    if let Some(s) = out.session { chat.agents.insert(conn.id.clone(), (s, chat.msgs.len())); }
    if out.tokens > 0 { chat.tokens = out.tokens; run.emit(json!({"t": "usage", "tokens": out.tokens, "context": out.context})); }
    match out.error { Some(e) => Err(e), None => Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// One test, because UB_HOME is shared by the whole process.
    #[test]
    fn chats_can_be_renamed_searched_undone_and_exported() {
        let h = std::env::temp_dir().join(format!("ub-test-home-{}", std::process::id()));
        let _ = fs::remove_dir_all(&h);
        std::env::set_var("UB_HOME", &h);
        let e = Engine::new(Arc::new(|_| {})).unwrap();
        assert!(h.join("outputs").is_dir() && h.join("AGENTS.md").is_file() && config::instructions(&h).is_empty());
        assert_eq!(config::prompts().len(), 3);
        config::set_instructions(&h, "Be brief.").unwrap();
        assert_eq!(config::instructions(&h), "Be brief.");
        assert!(system(&Config::default(), None, None).contains("Be brief."));

        let (a, b, c) = (h.join("a.txt"), h.join("b.txt"), h.join("c.txt"));
        for (p, t) in [(&a, "new"), (&b, "made"), (&c, "touched by the user")] { fs::write(p, t).unwrap(); }
        let ch = |p: &PathBuf, before: Option<&str>, after: &str| Change { path: p.clone(), before: before.map(String::from), after: after.into() };
        let mut chat = Chat { id: "t1".into(), title: "First".into(), undo: vec![ch(&a, Some("old"), "new"), ch(&b, None, "made"), ch(&c, Some("x"), "y")],
            msgs: vec![Msg::User { text: "find the Needle".into(), files: vec![] }], events: vec![json!({"t": "user", "text": "hi"}), json!({"t": "text", "s": "hello"})], ..Default::default() };
        chat.save().unwrap();
        change_meta("t1", |m| { m.title = "Second".into(); m.pinned = true }).unwrap();
        chat.save().unwrap(); // a running reply saves its old copy: the new name has to survive
        assert_eq!((list_chats()[0].title.as_str(), list_chats()[0].pinned), ("Second", true));
        assert_eq!(search("needle"), ["t1"]);
        assert!(search("nothing").is_empty());

        assert!(e.undo("t1").unwrap().contains("2 files"));
        assert_eq!((fs::read_to_string(&a).unwrap().as_str(), b.exists(), fs::read_to_string(&c).unwrap().as_str()), ("old", false, "touched by the user"));
        assert!(e.undo("t1").is_err());
        assert_eq!(Chat::load("t1").unwrap().markdown(), "# Second\n\n## You\n\nhi\n\n## AI\n\nhello");

        // a branch keeps what came before the given number of last messages
        let user = |t: &str| Msg::User { text: t.into(), files: vec![] };
        let ev = |t: &str| json!({"t": "user", "text": t});
        Chat { id: "t2".into(), title: "Long".into(), msgs: vec![user("a"), user("b"), user("c")], events: vec![ev("a"), ev("b"), ev("c")], ..Default::default() }.save().unwrap();
        let b = Chat::load(&e.branch("t2", 1).unwrap()).unwrap();
        assert_eq!((b.title.as_str(), b.msgs.len(), b.events.len(), Chat::load("t2").unwrap().msgs.len()), ("Long (branch)", 2, 2, 3));
        assert_eq!(Chat::load(&e.branch(&b.id, 0).unwrap()).unwrap().title, "Long (branch)");
        assert!(e.branch("t2", 3).is_err());
        for c in list_chats().iter().filter(|c| c.id != "t1") { e.delete(&c.id).unwrap() }

        // reading a skill's files doesn't need permission, changing them does
        let root = h.join("projects");
        let a = json!({"path": h.join("skills/new-skill/SKILL.md")});
        assert_eq!((tools::need(&root, "read_file", &a), tools::need(&root, "edit_file", &a)), (Need::Nothing, Need::Outside));
        assert_eq!(tools::need(&root, "read_file", &json!({"path": h.join("skills/../config.json")})), Need::Outside);

        // a change made elsewhere survives a change made here
        Config::change(|c| { c.accent = "jade".into(); Ok(()) }).unwrap();
        e.change(|c| { c.zoom = 120; Ok(()) }).unwrap();
        let c = Config::load().unwrap();
        assert_eq!((c.accent.as_str(), c.zoom), ("jade", 120));
        e.delete("t1").unwrap();
        assert!(list_chats().is_empty());
        let _ = fs::remove_dir_all(&h);
    }
}

//! ub: UnrealBreaks in the terminal.
// The standard ones panic when the reader is gone, as in `ub "..." | head`
macro_rules! print { ($($a:tt)*) => { if std::io::Write::write_fmt(&mut std::io::stdout(), format_args!($($a)*)).is_err() { std::process::exit(0) } } }
macro_rules! println { () => { print!("\n") }; ($($a:tt)*) => {{ print!("{}\n", format_args!($($a)*)) }} }

use serde_json::Value;
use std::{io::{self, IsTerminal, Read, Write}, sync::{atomic::{AtomicU8, Ordering::SeqCst}, Arc, Mutex}, time::Instant};
use unrealbreaks::{agents, api, config::{self, Config, Connection, Kind, PRESETS}, engine::{self, Answer, Engine}, plugins};

const HELP: &str = "ub: every AI you use, in one place

  ub                     chat in this folder
  ub \"your question\"     answer once and exit (piped text is added to it)
  ub connect             connect an AI: API key, local model, or account
  ub models [text]       list models
  ub use <model>         switch model
  ub remove <name>       remove a connection and its key
  ub chats               list this folder's chats
  ub effort [level]      how long the model thinks: default, low, medium, high ...
  ub skills              list skills
  ub plugins             list plugins, and how to add one
  ub home                open the UnrealBreaks folder: outputs, prompts, skills, AGENTS.md
  ub app                 open the window

Options
  -c, --continue         go on with the latest chat in this folder
  -r, --resume <number>  go on with a chat from `ub chats`
  -p, --plan             look around and propose, change nothing
  -y, --yes              allow every edit and command without asking
  -h, --help   -V, --version

While chatting
  /model [text]   list or switch models     /undo    undo the last reply's file edits
  /plan  /build   propose only, or do it    /retry   answer the last message again
  /new   /chats   start or list chats       /branch  copy this chat and go on in the copy
  /effort [level] how long it thinks        /<name>  use a skill or a saved prompt;
                                                     /skills and /prompts list them
  /help  /exit                              Ctrl+C   stop a reply";

struct Ink { on: bool }
impl Ink {
    fn c(&self, code: &str, s: &str) -> String { if self.on { format!("\x1b[{code}m{s}\x1b[0m") } else { s.into() } }
    fn gold(&self, s: &str) -> String { self.c("38;2;226;180;107", s) }
    fn ash(&self, s: &str) -> String { self.c("38;2;141;132;121", s) }
    fn red(&self, s: &str) -> String { self.c("38;2;224;108;117", s) }
    fn green(&self, s: &str) -> String { self.c("38;2;159;216;165", s) }
}

#[cfg(windows)]
fn vt() -> bool {
    use windows_sys::Win32::System::Console::*;
    unsafe {
        SetConsoleOutputCP(65001);
        [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE].iter().all(|h| { let h = GetStdHandle(*h); let mut m = 0; GetConsoleMode(h, &mut m) == 0 || SetConsoleMode(h, m | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0 })
    }
}
#[cfg(not(windows))]
fn vt() -> bool { true }

fn line(prompt: &str) -> Option<String> {
    eprint!("{prompt}");
    let _ = io::stderr().flush();
    let mut s = String::new();
    match io::stdin().read_line(&mut s) { Ok(0) | Err(_) => None, Ok(_) => Some(s.trim().to_string()) }
}
fn die(s: &str) -> ! { eprintln!("{}", Ink { on: io::stderr().is_terminal() }.red(s)); std::process::exit(1) }
/// Model output must not be able to drive the terminal (move the cursor, change the title, hide text).
fn safe(s: &str) -> String { s.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect() }

/// Steps go to stderr and the answer to stdout, so `ub "..." > file` keeps only the answer.
struct Screen { ink: Ink, last: &'static str, fresh_line: bool, kinds: std::collections::HashMap<String, String>, asks: Vec<(String, String, String)>, failed: bool }
impl Screen {
    fn step(&mut self, label: &str, s: &str) {
        if !self.fresh_line { eprintln!(); }
        eprintln!("  {} {} {}", self.ink.gold("◆"), self.ink.ash(label), safe(s));
        self.fresh_line = true;
        self.last = "step";
    }
    fn show(&mut self, e: &Value) {
        let s = |k: &str| e[k].as_str().unwrap_or("");
        match s("t") {
            "text" => {
                if self.last != "text" { if !self.fresh_line { eprintln!(); } if self.last != "" { eprintln!(); } }
                let t = safe(s("s"));
                let t = if self.last == "text" { t.as_str() } else { t.trim_start() };
                if t.is_empty() { return }
                self.last = "text";
                print!("{t}");
                let _ = io::stdout().flush();
                self.fresh_line = t.ends_with('\n');
            }
            "think" => {
                if self.last != "think" { if !self.fresh_line { eprintln!(); } eprint!("  {} ", self.ink.gold("◇")); self.last = "think"; }
                eprint!("{}", self.ink.ash(&safe(s("s")).replace('\n', "\n    ")));
                self.fresh_line = false;
            }
            "tool" => {
                self.kinds.insert(s("id").into(), s("kind").into());
                match s("kind") {
                    "read" => self.step("Reading", s("path")),
                    "list" => self.step("Looking in", s("path")),
                    "search" => self.step("Searching for", s("query")),
                    "run" => self.step("$", s("cmd")),
                    "web" => self.step("Opening", s("path")),
                    "skill" => self.step("Using the skill", s("name")),
                    "plugin" => self.step(&format!("{}:", s("plugin")), &format!("{} {}", s("name"), s("detail").split_whitespace().collect::<Vec<_>>().join(" "))),
                    "condense" => self.step("Condensing", "shortening the earlier conversation"),
                    "edit" => {
                        let d = &e["diff"];
                        self.step(if e["new"] == true { "Creating" } else { "Editing" }, &format!("{}  +{} -{}", s("path"), d["added"], d["removed"]));
                        for l in d["lines"].as_array().into_iter().flatten() {
                            let (m, t) = (l[0].as_str().unwrap_or(" "), safe(&format!("{} {}", l[0].as_str().unwrap_or(" "), l[1].as_str().unwrap_or(""))));
                            eprintln!("    {}", match m { "+" => self.ink.green(&t), "-" => self.ink.red(&t), _ => self.ink.ash(&t) });
                        }
                    }
                    "weigh" => {
                        self.step("Mulling", s("question"));
                        for (i, o) in e["options"].as_array().into_iter().flatten().enumerate() {
                            let win = e["choice"] == i;
                            let t = safe(&format!("{} {:>3}  {}", if win { "✓" } else { " " }, o["score"].as_f64().unwrap_or(0.0), o["title"].as_str().unwrap_or("")));
                            eprintln!("    {}", if win { self.ink.gold(&t) } else { self.ink.ash(&t) });
                        }
                        eprintln!("    {}", safe(s("reason")));
                    }
                    _ => self.step(s("name"), s("detail")),
                }
            }
            "done_tool" => {
                let out = safe(s("out"));
                let run = self.kinds.get(s("id")).is_some_and(|k| k == "run");
                if out.trim().is_empty() || (e["ok"] == true && !run) { return }
                let ls: Vec<_> = out.trim().lines().collect();
                if ls.len() > 12 { eprintln!("    {}", self.ink.ash(&format!("… {} lines above", ls.len() - 12))); }
                for l in &ls[ls.len().saturating_sub(12)..] { eprintln!("    {}", if e["ok"] == true { self.ink.ash(l) } else { self.ink.red(l) }); }
                self.fresh_line = true;
            }
            "ask" => self.asks.push((s("chat").into(), s("id").into(), s("kind").into())),
            "note" | "no_effort" => self.step("", s("s")),
            "error" => { self.failed = true; if !self.fresh_line { eprintln!(); } eprintln!("{}", self.ink.red(&safe(s("s")))); self.fresh_line = true; }
            "done" => { if !self.fresh_line { println!(); } eprintln!("{}", self.ink.ash(&format!("{} {}s", if e["stopped"] == true { "Stopped after" } else { "Took" }, e["secs"]))); self.fresh_line = true; }
            "idle" => if let Some(x) = e["error"].as_str() { eprintln!("{}", self.ink.red(x)) },
            _ => {}
        }
    }
}

struct App { eng: Arc<Engine>, scr: Arc<Mutex<Screen>>, folder: String, busy: Arc<Mutex<Option<String>>> }
impl App {
    /// Send and wait, answering permission questions on the way. Returns false if it failed.
    fn turn(&self, chat: &str, text: &str, plan: bool, retry: bool) -> bool {
        { let mut s = self.scr.lock().unwrap(); s.failed = false; s.last = ""; s.fresh_line = true; }
        *self.busy.lock().unwrap() = Some(chat.into());
        let h = match self.eng.send(chat, Some(self.folder.clone()), text, vec![], plan, retry) { Ok(h) => h, Err(e) => { *self.busy.lock().unwrap() = None; eprintln!("{}", self.scr.lock().unwrap().ink.red(&e)); return false } };
        while !h.is_finished() {
            let ask = self.scr.lock().unwrap().asks.pop();
            if let Some((c, id, kind)) = ask {
                let q = match kind.as_str() { "edit" => "Make this edit?", "run" => "Run this command?", "web" => "Open this page?", k if k.starts_with("plugin:") => "Use this tool?", _ => "This is outside the project folder. Allow it?" };
                let a = if !io::stdin().is_terminal() { eprintln!("  Not allowed: nobody is here to ask. Use --yes to allow everything."); Answer::No } else {
                    let all = if kind == "outside" { "" } else { "  a = yes, for this whole chat" };
                    match line(&format!("  {q} [y/n]{all} ")).as_deref().map(str::to_lowercase).as_deref() { Some("y" | "yes") => Answer::Yes, Some("a") if kind != "outside" => Answer::Always, _ => Answer::No }
                };
                self.eng.answer(&c, &id, a);
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        *self.busy.lock().unwrap() = None;
        !self.scr.lock().unwrap().failed
    }
}

fn connect(ink: &Ink) -> Result<(), String> {
    eprintln!("{}", ink.gold("Connect an AI"));
    let mut n = 0;
    let mut row = |s: String| { n += 1; eprintln!("  {n:>2}  {s}") };
    row(format!("Claude Code   {}", ink.ash("your own installed copy, with its sign-in")));
    row(format!("Codex         {}", ink.ash("your own installed copy, with its sign-in")));
    for p in PRESETS { row(format!("{:<14}{}", p.name, ink.ash(if p.key_page.is_empty() { "on this computer" } else { "API key" }))) }
    row(format!("Other         {}", ink.ash("any address that speaks the OpenAI or Anthropic format")));
    let pick: usize = line("Number: ").and_then(|s| s.parse().ok()).filter(|i| (1..=n).contains(i)).ok_or("Nothing connected.")?;
    let c = if pick <= 2 {
        let (bin, name, kind) = [("claude", "Claude Code", Kind::ClaudeCode), ("codex", "Codex", Kind::Codex)][pick - 1];
        match agents::status(bin) {
            "missing" => return Err(format!("{name} isn't installed on this computer.")),
            "signed-out" => { agents::sign_in(bin, true)?; if agents::status(bin) != "ready" { return Err(format!("Not signed in to {name} yet. Run `ub connect` to try again.")) } }
            _ => {}
        }
        Connection { id: bin.into(), name: name.into(), kind, base_url: String::new(), models: if pick == 1 { agents::claude_models() } else { agents::codex_models()? } }
    } else {
        let (name, kind, url, page) = match PRESETS.get(pick - 3) {
            Some(p) => {
                let url = line(&format!("Base URL [{}]: ", p.url)).filter(|u| !u.is_empty()).unwrap_or(p.url.into());
                (p.name.to_string(), p.kind, url, p.key_page)
            }
            None => {
                let name = line("Name: ").filter(|s| !s.is_empty()).ok_or("A name is needed.")?;
                let kind = if line("Format, 1 = OpenAI, 2 = Anthropic [1]: ").as_deref() == Some("2") { Kind::Anthropic } else { Kind::Openai };
                (name, kind, line("Base URL: ").unwrap_or_default(), "")
            }
        };
        let url = api::clean_url(kind, &url)?;
        if !page.is_empty() { eprintln!("{}", ink.ash(&format!("Get a key at {page}"))); }
        let key = rpassword::prompt_password("API key (hidden, Enter if none): ").map_err(|e| e.to_string())?;
        let key = key.trim();
        let id = Config::load()?.id_for(&name, &url);
        let mut c = Connection { id, name, kind, base_url: url, models: vec![] };
        c.models = api::models(&c, (!key.is_empty()).then_some(key)).map_err(|e| e.explain(&c))?;
        if c.models.is_empty() { let m = line("This address doesn't list its models. Model name: ").filter(|s| !s.is_empty()).ok_or("A model name is needed.")?; c.models.push(config::Model::named(&m, &m)); }
        if key.is_empty() { config::delete_key(&c.id) } else { config::set_key(&c.id, key)? }
        c
    };
    let (name, count) = (c.name.clone(), c.models.len());
    let (cfg, _) = Config::change(|cfg| { cfg.put(c); Ok(()) })?;
    eprintln!("{} {name} is connected, with {count} models. Using {}. Change it with: ub use <model>", ink.gold("◆"), cfg.model);
    Ok(())
}

/// Switch to the model whose id is `q`, or the only one containing it.
fn choose(cfg: &mut Config, q: &str) -> Result<String, String> {
    let l = q.to_lowercase();
    let all: Vec<(String, String)> = cfg.connections.iter().flat_map(|c| c.models.iter().map(move |m| (c.id.clone(), m.id.clone()))).collect();
    let exact: Vec<_> = all.iter().filter(|(c, m)| m.to_lowercase() == l || format!("{c}/{m}").to_lowercase() == l).collect();
    let near: Vec<_> = all.iter().filter(|(c, m)| format!("{c}/{m}").to_lowercase().contains(&l)).collect();
    let hit = match (exact.as_slice(), near.as_slice()) {
        ([x, ..], _) | ([], [x]) => (*x).clone(),
        ([], []) => return Err(format!("No model matches “{q}”.")),
        (_, many) => return Err(format!("Several models match:\n{}", many.iter().take(20).map(|(c, m)| format!("  {c}/{m}")).collect::<Vec<_>>().join("\n"))),
    };
    (cfg.connection, cfg.model) = hit;
    Ok(format!("Using {} from {}.", cfg.model, cfg.connection))
}

fn effort(cfg: &mut Config, q: &str) -> Result<String, String> {
    let (_, m) = cfg.current().ok_or("Connect an AI first.")?;
    let has = m.levels();
    if has.is_empty() { return Ok(format!("{} has no effort levels.", m.name)) }
    let q = q.trim().to_lowercase();
    if !q.is_empty() {
        let v = if q == "default" { String::new() } else { q };
        if !v.is_empty() && !has.contains(&v) { return Err(format!("{} has these levels: default, {}.", m.name, has.join(", "))) }
        cfg.effort = v;
    }
    let now = m.effort(&cfg.effort);
    Ok(format!("Effort: {}. Levels of {}: default, {}.", if now.is_empty() { "default" } else { now }, m.name, has.join(", ")))
}

fn list_skills(folder: &str, ink: &Ink) {
    let v = plugins::skills(&Config::load().unwrap_or_default(), Some(std::path::Path::new(folder)));
    if v.is_empty() { println!("No skills yet. Put them in {}", config::home().join("skills").display()) }
    for s in v { println!("  {}  {}", ink.gold(&format!("/{}", s.name)), ink.ash(&safe(&s.description.chars().take(90).collect::<String>()))); }
}

const PLUGIN_HELP: &str = "Add one from Git or a folder:   ub plugins add <address or folder>
Add an MCP server:              ub plugins server <name> <address or command>
Then:                           ub plugins on|off|remove <name>
A plugin that is on can run programs on this computer. Add only what you trust.";

fn plugin(words: &[String], ink: &Ink) -> Result<String, String> {
    config::ensure_home().map_err(|e| e.to_string())?;
    let cfg = Config::load()?;
    let w: Vec<&str> = words.iter().map(String::as_str).collect();
    let known = |n: &str| plugins::plugins(&cfg).into_iter().find(|p| p.name.eq_ignore_ascii_case(n)).map(|p| p.name).ok_or(format!("There is no plugin called {n}."));
    let switch = |n: &str, on: bool| Config::change(|c| { c.plugins.retain(|p| p != n); if on { c.plugins.push(n.into()) } Ok(()) });
    let check = |n: &str| {
        let (pool, cfg) = (plugins::Pool::default(), Config { plugins: vec![n.into()], ..Default::default() });
        let (tools, bad) = pool.tools(&cfg, &|| false);
        match bad.first() { Some(b) => Err(b.clone()), None => Ok(format!("{n} is on{}.", if tools.is_empty() { String::new() } else { format!(", with {} tool{}", tools.len(), if tools.len() == 1 { "" } else { "s" }) })) }
    };
    match w[..] {
        [] => {
            let ps = plugins::plugins(&cfg);
            if ps.is_empty() { println!("No plugins yet."); }
            for p in ps { println!("  {} {}  {}", if p.on { ink.gold("◆") } else { " ".into() }, p.name, ink.ash(&safe(&p.description))); }
            Ok(format!("\n{PLUGIN_HELP}"))
        }
        ["add", from] => {
            let (kind, name) = if from.contains("://") { plugins::add_git(from)? } else { plugins::add_folder(&std::fs::canonicalize(from).map_err(|e| format!("{from}: {e}"))?, None)? };
            Ok(if kind == "skill" { format!("Added. See: ub skills") } else { format!("Added {name}. It can run programs on this computer; turn it on with: ub plugins on {name}") })
        }
        ["server", name, ref rest @ ..] if !rest.is_empty() => {
            let target = if rest.len() == 1 { rest[0].to_string() } else { rest.iter().map(|a| format!("\"{a}\"")).collect::<Vec<_>>().join(" ") };
            let token = if target.contains("://") && io::stdin().is_terminal() { rpassword::prompt_password("Token (hidden, Enter if none): ").map_err(|e| e.to_string())? } else { String::new() };
            let name = plugins::add_server(name, &target, &token)?;
            switch(&name, true)?;
            check(&name)
        }
        ["on", n] => { let n = known(n)?; switch(&n, true)?; check(&n) }
        ["off", n] => { let n = known(n)?; switch(&n, false)?; Ok(format!("{n} is off.")) }
        ["remove", n] => { let n = known(n)?; switch(&n, false)?; plugins::remove_plugin(&n)?; Ok(format!("Removed {n}.")) }
        _ => Err(PLUGIN_HELP.into()),
    }
}

/// This folder's chats, newest first.
fn chats_here(folder: &str) -> Vec<engine::Meta> { engine::list_chats().into_iter().filter(|m| m.folder.as_deref() == Some(folder)).collect() }
fn ago(t: u64) -> String {
    let s = engine::now().saturating_sub(t);
    match s { 0..=59 => "now".into(), 60..=3599 => format!("{}m", s / 60), 3600..=86399 => format!("{}h", s / 3600), _ => format!("{}d", s / 86400) }
}
fn list_chats(folder: &str) {
    let v = chats_here(folder);
    if v.is_empty() { println!("No chats in this folder yet.") }
    for (i, m) in v.iter().enumerate().take(30) { println!("{:>3}  {:>4}  {}", i + 1, ago(m.updated), safe(&m.title)); }
}

fn list_models(cfg: &Config, q: &str, ink: &Ink) {
    for c in &cfg.connections {
        let ms: Vec<_> = c.models.iter().filter(|m| format!("{}/{}", c.id, m.id).to_lowercase().contains(&q.to_lowercase())).collect();
        if ms.is_empty() { continue }
        println!("{}", ink.gold(&c.name));
        for m in ms { println!("  {} {}", if c.id == cfg.connection && m.id == cfg.model { "◆" } else { " " }, m.id); }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let ink = || Ink { on: io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none() && vt() };
    let (mut cont, mut plan, mut yes, mut words) = (None, false, false, vec![]);
    let mut raw = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            _ if raw => words.push(a.clone()),
            "--" => raw = true,
            "-c" | "--continue" => cont = Some(1),
            "-r" | "--resume" => cont = Some(it.next().and_then(|n| n.parse().ok()).filter(|n| *n > 0).unwrap_or_else(|| die("Give the chat's number from `ub chats`, for example: ub -r 2"))),
            "-p" | "--plan" => plan = true,
            "-y" | "--yes" => yes = true,
            "-h" | "--help" => return println!("{HELP}"),
            "-V" | "--version" => return println!("ub {}", env!("CARGO_PKG_VERSION")),
            f if f.starts_with('-') => die(&format!("Unknown option {f}. See ub --help.")),
            _ => words.push(a.clone()),
        }
    }
    let rest = words.get(1..).unwrap_or(&[]).join(" ");
    let ok = |r: Result<String, String>| match r { Ok(s) => println!("{s}"), Err(e) => die(&e) };
    let load = || Config::load().unwrap_or_else(|e| die(&e));
    let folder = std::env::current_dir().unwrap_or_else(|e| die(&e.to_string())).to_string_lossy().into_owned();
    match words.first().map(String::as_str) {
        Some("connect") if words.len() == 1 => return if let Err(e) = connect(&ink()) { die(&e) },
        Some("models") if words.len() <= 2 => return list_models(&load(), &rest, &Ink { on: io::stdout().is_terminal() && vt() }),
        Some("use") if words.len() == 2 => return ok(Config::change(|c| choose(c, &rest)).map(|r| r.1)),
        Some("remove") if words.len() >= 2 => {
            let c = load().connections.iter().find(|c| c.id == rest || c.name.eq_ignore_ascii_case(&rest)).cloned().unwrap_or_else(|| die(&format!("There is no connection called {rest}.")));
            config::delete_key(&c.id);
            return ok(Config::change(|cfg| { cfg.remove(&c.id); Ok(()) }).map(|_| format!("Removed {} and its key.", c.name)));
        }
        Some("effort") if words.len() <= 2 => return ok(Config::change(|c| effort(c, &rest)).map(|r| r.1)),
        Some("skills") if words.len() == 1 => { let _ = config::ensure_home(); return list_skills(&folder, &Ink { on: io::stdout().is_terminal() && vt() }) }
        Some("plugins") if words.len() == 1 || ["add", "server", "on", "off", "remove"].contains(&words[1].as_str()) => return ok(plugin(&words[1..], &Ink { on: io::stdout().is_terminal() && vt() })),
        Some("chats") if words.len() == 1 => return list_chats(&folder),
        Some("home") if words.len() == 1 => {
            let r = config::ensure_home().map_err(|e| e.to_string()).and_then(|_| unrealbreaks::os::open(config::home().as_os_str()));
            return ok(r.map(|_| config::home().display().to_string()));
        }
        Some("app") if words.len() == 1 => {
            // follows the link that puts ub on PATH
            let exe = std::env::current_exe().and_then(|p| p.canonicalize()).unwrap_or_default().with_file_name(if cfg!(windows) { "UnrealBreaks.exe" } else { "UnrealBreaks" });
            return if let Err(e) = unrealbreaks::os::launch(&exe) { die(&format!("{e} ({})", exe.display())) };
        }
        _ => {}
    }

    if load().current().is_none() {
        if !io::stdin().is_terminal() { die("Nothing is connected yet. Run: ub connect") }
        if let Err(e) = connect(&ink()) { die(&e) }
    }
    let scr = Arc::new(Mutex::new(Screen { ink: ink(), last: "", fresh_line: true, kinds: Default::default(), asks: vec![], failed: false }));
    let s2 = scr.clone();
    let eng = Engine::new(Arc::new(move |e| s2.lock().unwrap().show(&e))).unwrap_or_else(|e| die(&e));
    eng.all.store(yes, SeqCst);
    let app = App { eng, scr, folder, busy: Default::default() };
    let mut chat = match cont {
        Some(n) => match chats_here(&app.folder).get(n - 1) { Some(m) => { eprintln!("{}", app.scr.lock().unwrap().ink.ash(&format!("Going on with: {}", safe(&m.title)))); m.id.clone() } None if n == 1 => engine::new_id(), None => die("There is no chat with that number. See: ub chats") },
        None => engine::new_id(),
    };

    // first Ctrl+C stops the reply, a second one quits
    let (eng, busy, hits, t0) = (app.eng.clone(), app.busy.clone(), AtomicU8::new(0), Instant::now());
    let last = Mutex::new(t0);
    let _ = ctrlc::set_handler(move || {
        let mut l = last.lock().unwrap();
        if l.elapsed().as_secs() > 3 { hits.store(0, SeqCst) }
        *l = Instant::now();
        match busy.lock().unwrap().as_deref() { Some(c) if hits.fetch_add(1, SeqCst) == 0 => eng.stop(c), _ => std::process::exit(130) }
    });

    let piped = if io::stdin().is_terminal() { String::new() } else { let mut b = vec![]; let _ = io::stdin().take(2_000_000).read_to_end(&mut b); String::from_utf8_lossy(&b).into_owned() };
    if !words.is_empty() || !piped.trim().is_empty() {
        let q = [words.join(" "), piped.trim().to_string()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n\n");
        std::process::exit(!app.turn(&chat, &q, plan, false) as i32);
    }

    let ink = ink();
    let head = |cfg: &Config| eprintln!("{} {}", ink.gold("◆ UnrealBreaks"), ink.ash(&format!("{} · {} · /help", cfg.model, cfg.connection)));
    head(&app.eng.cfg.lock().unwrap());
    loop {
        let Some(l) = line(&format!("\n{} ", ink.gold(if plan { "plan ›" } else { "›" }))) else { break };
        let (cmd, arg) = l.split_once(' ').unwrap_or((&l, ""));
        match cmd {
            "" => {}
            "/exit" | "/quit" => break,
            "/help" => eprintln!("{HELP}"),
            "/plan" => { plan = true; eprintln!("Plan: proposes changes, makes none.") }
            "/build" => { plan = false; eprintln!("Build: can edit files and run commands.") }
            "/new" => { chat = engine::new_id(); eprintln!("New chat.") }
            "/model" | "/models" if arg.is_empty() => list_models(&app.eng.cfg.lock().unwrap(), "", &ink),
            "/model" => eprintln!("{}", app.eng.change(|c| choose(c, arg)).unwrap_or_else(|e| e)),
            "/undo" => eprintln!("{}", app.eng.undo(&chat).unwrap_or_else(|e| e)),
            "/retry" => { app.turn(&chat, "", plan, true); }
            "/effort" => eprintln!("{}", app.eng.change(|c| effort(c, arg)).unwrap_or_else(|e| e)),
            "/skills" => list_skills(&app.folder, &ink),
            "/branch" => match app.eng.branch(&chat, 0) { Ok(id) => { chat = id; eprintln!("You're in a copy of this chat now. The first one stays as it was.") } Err(e) => eprintln!("{e}") },
            "/chats" => list_chats(&app.folder),
            "/prompts" => for (n, t) in config::prompts() { eprintln!("  {}  {}", ink.gold(&format!("/{n}")), ink.ash(&t.lines().next().unwrap_or("").chars().take(80).collect::<String>())) },
            c if c.starts_with('/') && !c[1..].contains('/') => match config::prompts().into_iter().find(|(n, _)| n.eq_ignore_ascii_case(&c[1..])) {
                Some((_, t)) => { app.turn(&chat, &[t.as_str(), arg].join("\n\n"), plan, false); }
                None if plugins::skills(&app.eng.cfg.lock().unwrap(), Some(std::path::Path::new(&app.folder))).iter().any(|s| s.name.eq_ignore_ascii_case(&c[1..])) => { app.turn(&chat, &l, plan, false); }
                None => eprintln!("There is no command, skill or saved prompt called {c}. See /help."),
            },
            _ => { app.turn(&chat, &l, plan, false); }
        }
    }
}

//! Settings, connections and API keys. Keys live in the system's credential store, never in a file.
use serde::{Deserialize, Serialize};
use std::{fs, io, path::{Path, PathBuf}};

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// Chat Completions: OpenAI and nearly every other provider
    Openai,
    /// Messages: Anthropic and services that copy its format
    Anthropic,
    /// The Claude Code program installed on this computer, with its own sign-in
    ClaudeCode,
    /// The Codex program installed on this computer, with its own sign-in
    Codex,
}
impl Kind {
    pub fn is_agent(self) -> bool { matches!(self, Kind::ClaudeCode | Kind::Codex) }
}

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Model {
    pub id: String,
    pub name: String,
    pub context: Option<u64>,
    pub max_out: Option<u64>,
    /// Claude models that accept adaptive thinking
    pub adaptive: bool,
    /// the effort levels it takes, if the provider says; empty if it has none
    pub efforts: Option<Vec<String>>,
}
pub const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
/// The levels a provider lists, lightest first. Names it made up itself are kept, after the known ones.
pub fn efforts<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let rank = |n: &str| ["none", "minimal"].iter().chain(&EFFORTS).chain(&["ultra"]).position(|l| *l == n).unwrap_or(99);
    let mut v: Vec<String> = names.filter(|n| !n.is_empty()).map(String::from).collect();
    v.sort_by_key(|n| rank(n));
    v.dedup();
    v
}
impl Model {
    pub fn levels(&self) -> Vec<String> { self.efforts.clone().unwrap_or_else(|| EFFORTS[..3].iter().map(|e| e.to_string()).collect()) }
    /// The chosen effort if this model has it, or "" for the model's own default.
    pub fn effort<'a>(&self, want: &'a str) -> &'a str { if self.levels().iter().any(|l| l == want) { want } else { "" } }
    pub fn named(id: &str, name: &str) -> Self { Model { id: id.into(), name: name.into(), ..Default::default() } }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Connection {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub models: Vec<Model>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub connections: Vec<Connection>,
    pub connection: String,
    pub model: String,
    /// "ask" | "edits" (file edits run without asking) | "all"
    pub approval: String,
    /// "" (the model's default) or a level's name
    pub effort: String,
    /// use AGENTS.md in the home folder
    pub instructions_on: bool,
    pub compact: bool,
    /// give chats without a project a folder in outputs/
    pub outputs: bool,
    /// skills switched off, by name
    pub skills_off: Vec<String>,
    /// plugins switched on: they can run programs, so one that is only dropped in stays off
    pub plugins: Vec<String>,
    /// the project new chats start in
    pub folder: Option<String>,
    pub projects: Vec<String>,
    /// where "New project" makes folders; projects/ in the home folder if not set
    pub projects_dir: Option<String>,
    /// "enter" | "mod" (Ctrl or Cmd + Enter)
    pub send_key: String,
    pub steps_open: bool,
    pub sound: bool,
    pub accent: String,
    pub seams: bool,
    pub calm: bool,
    /// percent
    pub zoom: u32,
    /// x, y, width, height and 1 if maximized
    pub window: Option<[i32; 5]>,
}
impl Default for Config {
    fn default() -> Self {
        Config {
            connections: vec![], connection: String::new(), model: String::new(), approval: "ask".into(), effort: String::new(),
            instructions_on: true, compact: true, outputs: true, skills_off: vec![], plugins: vec![], folder: None, projects: vec![], projects_dir: None, send_key: "enter".into(),
            steps_open: false, sound: false, accent: "gold".into(), seams: true, calm: false, zoom: 100, window: None,
        }
    }
}

/// Everything the app keeps is in one folder people can open: ~/.unrealbreaks
pub fn home() -> PathBuf {
    if let Some(d) = std::env::var_os("UB_HOME").filter(|d| !d.is_empty()) { return d.into(); }
    PathBuf::from(std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap_or_default()).join(".unrealbreaks")
}

const AGENTS_NOTE: &str = "<!-- Whatever you write below is given to the AI at the start of every new chat. -->";
const PROMPTS: &[(&str, &str)] = &[
    ("explain", "Explain how this works, step by step, for someone who has never seen it. Start with the big picture."),
    ("find-bugs", "Look for real bugs here. For each one show the exact line, what goes wrong and with which input. Leave out style opinions."),
    ("write-tests", "Write tests for the behavior that matters most here, including the edge cases. Run them and show the result."),
];

const SAMPLE_SKILL: &str = "---
name: new-skill
description: Writes a new skill for UnrealBreaks. Use it when the user wants to turn a way of working into a skill they can reuse.
---

# Write a skill

A skill is a folder with a SKILL.md in it. The AI sees only the name and description until a task matches, then reads the rest.

1. Ask what the skill should do and when it should be used, unless the user already said so.
2. Pick a short name with lowercase letters, numbers and hyphens.
3. Write `<skills folder>/<name>/SKILL.md`. The skills folder is the one this skill's own folder is in. Start the file like this one: `name`, then a `description` that says what it does and when to use it.
4. Under that, write the steps as you would explain them to a capable new colleague. Keep only what they couldn't guess. Put long reference material in separate files beside it and say when to read them.
5. Tell the user they can use it right away by typing /<name>.
";

/// Make the home folder the first time. Files the user deletes later stay deleted.
pub fn ensure_home() -> io::Result<()> {
    let h = home();
    if ["outputs", "chats", "skills", "plugins"].iter().all(|d| h.join(d).is_dir()) { return Ok(()) }
    fs::create_dir_all(&h)?;
    #[cfg(unix)]
    { use std::os::unix::fs::PermissionsExt; fs::set_permissions(&h, fs::Permissions::from_mode(0o700))?; } // chats are private
    let first = !h.join("prompts").exists();
    if !h.join("skills").exists() { write_atomic(&h.join("skills").join("new-skill").join("SKILL.md"), SAMPLE_SKILL)?; }
    for d in ["chats", "outputs", "projects", "prompts", "plugins"] { fs::create_dir_all(h.join(d))?; }
    if first {
        for (n, t) in PROMPTS { fs::write(h.join("prompts").join(format!("{n}.md")), t)?; }
        if !h.join("AGENTS.md").exists() { fs::write(h.join("AGENTS.md"), format!("{AGENTS_NOTE}\n"))?; }
    }
    Ok(())
}

/// The instructions in a folder's AGENTS.md, without the note this app puts there.
pub fn instructions(dir: &Path) -> String {
    fs::read_to_string(dir.join("AGENTS.md")).unwrap_or_default().trim_start_matches('\u{feff}').replace(AGENTS_NOTE, "").trim().to_string()
}
pub fn set_instructions(dir: &Path, text: &str) -> Result<(), String> {
    let note = if dir == home() { format!("{AGENTS_NOTE}\n\n") } else { String::new() };
    write_atomic(&dir.join("AGENTS.md"), &format!("{note}{}\n", text.trim())).map_err(|e| format!("Couldn't save the instructions: {e}"))
}

/// Turn what someone typed into a file or folder name every system accepts.
pub fn safe_name(s: &str) -> Option<String> {
    let s: String = s.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '-' } else { c }).take(80).collect();
    let s = s.trim_matches(|c: char| c == '.' || c.is_whitespace()).to_string();
    let stem = s.split('.').next().unwrap_or("").to_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.ends_with(|c: char| c.is_ascii_digit()));
    (!s.is_empty() && !reserved && s.chars().any(|c| c != '-')).then_some(s)
}

/// Saved prompts, (name, text), by name.
pub fn prompts() -> Vec<(String, String)> {
    let mut v: Vec<_> = fs::read_dir(home().join("prompts")).into_iter().flatten().flatten().map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "md" || x == "txt"))
        .filter_map(|p| Some((p.file_stem()?.to_string_lossy().into_owned(), fs::read_to_string(&p).ok()?.trim().to_string()))).collect();
    v.sort();
    v
}

/// Write to a side file first, so a crash can't leave half a file behind.
pub fn write_atomic(path: &Path, text: &str) -> io::Result<()> {
    if let Some(d) = path.parent() { fs::create_dir_all(d)?; }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    fs::write(&tmp, text)?;
    fs::rename(&tmp, path)
}

impl Config {
    fn path() -> PathBuf { home().join("config.json") }
    pub fn load() -> Result<Self, String> {
        let text = match fs::read_to_string(Self::path()) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            // starting empty here would wipe the connections on the next save
            Err(e) => return Err(format!("Couldn't read {}: {e}", Self::path().display())),
        };
        Ok(serde_json::from_str(&text).unwrap_or_else(|_| {
            // keep the damaged file instead of overwriting it on the next save
            let _ = fs::rename(Self::path(), Self::path().with_extension("broken.json"));
            Self::default()
        }))
    }
    /// Change the settings on disk. Read again first: the window and the terminal can both be open.
    pub fn change<T>(f: impl FnOnce(&mut Self) -> Result<T, String>) -> Result<(Self, T), String> {
        let mut c = Self::load()?;
        let r = f(&mut c)?;
        c.save()?;
        Ok((c, r))
    }
    pub fn projects_dir(&self) -> PathBuf { self.projects_dir.as_ref().map(PathBuf::from).unwrap_or_else(|| home().join("projects")) }
    /// List a folder as a project and make it the one new chats start in.
    pub fn open_project(&mut self, path: &str) {
        if !self.projects.iter().any(|p| p == path) { self.projects.insert(0, path.into()); }
        self.folder = Some(path.into());
    }
    fn save(&self) -> Result<(), String> {
        write_atomic(&Self::path(), &serde_json::to_string_pretty(self).unwrap()).map_err(|e| format!("Couldn't save settings: {e}"))
    }
    pub fn conn(&self, id: &str) -> Option<&Connection> { self.connections.iter().find(|c| c.id == id) }
    pub fn current(&self) -> Option<(Connection, Model)> {
        let c = self.conn(&self.connection)?.clone();
        let m = c.models.iter().find(|m| m.id == self.model).cloned().unwrap_or_else(|| Model::named(&self.model, &self.model));
        (!m.id.is_empty()).then_some((c, m))
    }
    /// Add or replace a connection and make it the current one.
    /// The id for a new connection. The same name at the same address is the same connection; another address gets its own id and key.
    pub fn id_for(&self, name: &str, base_url: &str) -> String {
        let slug: String = name.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect();
        (1..).map(|n| if n == 1 { slug.clone() } else { format!("{slug}-{n}") })
            .find(|id| self.conn(id).map_or(true, |c| !c.base_url.is_empty() && crate::api::host(&c.base_url) == crate::api::host(base_url))).unwrap()
    }
    pub fn put(&mut self, c: Connection) {
        let pick = ["claude-opus-5-6", "default"].iter().find_map(|p| c.models.iter().find(|m| m.id == *p)).or(c.models.first());
        if self.connection != c.id || !c.models.iter().any(|m| m.id == self.model) {
            self.model = pick.map(|m| m.id.clone()).unwrap_or_default();
        }
        self.connection = c.id.clone();
        match self.connections.iter_mut().find(|x| x.id == c.id) { Some(x) => *x = c, None => self.connections.push(c) }
    }
    pub fn remove(&mut self, id: &str) {
        self.connections.retain(|c| c.id != id);
        if self.connection == id {
            self.connection.clear();
            self.model.clear();
            if let Some(c) = self.connections.first().cloned() { self.put(c) }
        }
    }
}

fn entry(id: &str) -> Result<keyring::Entry, String> { keyring::Entry::new("UnrealBreaks", id).map_err(|e| e.to_string()) }
/// For servers without a credential store: UB_KEY_OPENAI for the connection "openai".
fn env_key(id: &str) -> Option<String> {
    let id: String = id.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' }).collect();
    std::env::var(format!("UB_KEY_{id}")).ok().filter(|k| !k.is_empty())
}
pub fn key(id: &str) -> Option<String> { env_key(id).or_else(|| entry(id).ok()?.get_password().ok()) }
pub fn set_key(id: &str, key: &str) -> Result<(), String> {
    if env_key(id).as_deref() == Some(key) { return Ok(()) }
    entry(id)?.set_password(key).map_err(|e| {
        let name: String = id.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' }).collect();
        let hint = if cfg!(target_os = "linux") { format!(" It needs GNOME Keyring, KWallet or KeePassXC. Without one, put the key in the environment variable UB_KEY_{name} and connect again.") } else { String::new() };
        format!("Couldn't store the key in the system's credential store: {e}.{hint}")
    })
}
pub fn delete_key(id: &str) { if let Ok(e) = entry(id) { let _ = e.delete_credential(); } }

pub struct Preset { pub name: &'static str, pub kind: Kind, pub url: &'static str, pub key_page: &'static str }
const fn p(name: &'static str, kind: Kind, url: &'static str, key_page: &'static str) -> Preset { Preset { name, kind, url, key_page } }
pub const PRESETS: &[Preset] = &[
    p("Anthropic", Kind::Anthropic, "https://api.anthropic.com", "https://platform.claude.com/settings/keys"),
    p("OpenAI", Kind::Openai, "https://api.openai.com/v1", "https://platform.openai.com/api-keys"),
    p("OpenRouter", Kind::Openai, "https://openrouter.ai/api/v1", "https://openrouter.ai/keys"),
    p("Google Gemini", Kind::Openai, "https://generativelanguage.googleapis.com/v1beta/openai", "https://aistudio.google.com/apikey"),
    p("DeepSeek", Kind::Openai, "https://api.deepseek.com", "https://platform.deepseek.com/api_keys"),
    p("Z.ai", Kind::Openai, "https://api.z.ai/api/paas/v4", "https://z.ai/manage-apikey/apikey-list"),
    p("Groq", Kind::Openai, "https://api.groq.com/openai/v1", "https://console.groq.com/keys"),
    p("xAI", Kind::Openai, "https://api.x.ai/v1", "https://console.x.ai"),
    p("Mistral", Kind::Openai, "https://api.mistral.ai/v1", "https://console.mistral.ai/api-keys"),
    p("Ollama", Kind::Openai, "http://localhost:11434/v1", ""),
    p("LM Studio", Kind::Openai, "http://localhost:1234/v1", ""),
    p("llama.cpp", Kind::Openai, "http://localhost:8080/v1", ""),
];

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn effort_levels_are_ordered_and_kept() {
        assert_eq!(efforts(["ultra", "own", "max", "low", "none", "low"].into_iter()), ["none", "low", "max", "ultra", "own"]);
    }
    #[test]
    fn names_work_on_every_system() {
        assert_eq!(safe_name(" my: site? ").as_deref(), Some("my- site-"));
        for bad in ["", "..", " . ", "///", "con", "NUL.txt", "com1"] { assert_eq!(safe_name(bad), None, "{bad}"); }
        assert_eq!(safe_name("../../x").as_deref(), Some("-..-x"));
        assert_eq!(safe_name("ポートフォリオ").as_deref(), Some("ポートフォリオ"));
    }
    #[test]
    fn old_and_partial_settings_still_load() {
        let c: Config = serde_json::from_str(r#"{"accent":"jade","instructions":"gone"}"#).unwrap();
        assert_eq!((c.accent.as_str(), c.zoom, c.compact), ("jade", 100, true));
    }
    #[test]
    fn same_name_elsewhere_keeps_both() {
        let mut c = Config::default();
        let conn = |id: &str, url: &str| Connection { id: id.into(), name: "My AI".into(), kind: Kind::Openai, base_url: url.into(), models: vec![] };
        c.put(conn("my-ai", "https://a.example/v1"));
        assert_eq!(c.id_for("My AI", "https://a.example/v1"), "my-ai");
        assert_eq!(c.id_for("my ai", "https://b.example/v1"), "my-ai-2");
        c.put(Connection { kind: Kind::Codex, ..conn("codex", "") });
        assert_eq!(c.id_for("Codex", "https://a.example/v1"), "codex-2"); // never replaces an account
    }
    #[test]
    fn removing_the_current_connection_picks_another() {
        let c = |id: &str| Connection { id: id.into(), name: id.into(), kind: Kind::Openai, base_url: String::new(), models: vec![Model::named("m", "m")] };
        let mut cfg = Config::default();
        cfg.put(c("a"));
        cfg.put(c("b"));
        assert_eq!(cfg.connection, "b");
        cfg.remove("b");
        assert_eq!((cfg.connection.as_str(), cfg.model.as_str()), ("a", "m"));
        cfg.remove("a");
        assert!(cfg.current().is_none());
    }
}

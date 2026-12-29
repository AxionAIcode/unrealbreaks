//! What a model may do on this computer. `need` says what the user has to approve before `run` may do it.
use serde_json::{json, Value};
use std::{fs, io::Read, path::{Component, Path, PathBuf}, process::{Command, Stdio}, sync::mpsc, time::{Duration, Instant}};

const MAX_READ: usize = 100_000;
const MAX_OUT: usize = 30_000;
const SKIP: &[&str] = &[".git", "node_modules", "target", "dist", "build", ".next", ".venv", "venv", "__pycache__", ".cache"];

/// (name, description, JSON schema)
pub type Spec = (String, String, Value);
pub fn specs() -> Vec<Spec> {
    let s = |d: &str| json!({"type": "string", "description": d});
    let n = |d: &str| json!({"type": "integer", "description": d});
    let obj = |props: Value, req: &[&str]| json!({"type": "object", "properties": props, "required": req, "additionalProperties": false});
    vec![
        ("read_file".into(), "Read a text file.".into(),
         obj(json!({"path": s("Path, relative to the project folder"), "start": n("First line, from 1"), "lines": n("How many lines, 2000 at most")}), &["path"])),
        ("list_files".into(), "List files under a folder. Dependency and build folders are left out.".into(),
         obj(json!({"path": s("Folder, the project folder if left out"), "pattern": s("Only names matching this, for example *.ts")}), &[])),
        ("search_files".into(), "Find lines containing some plain text (not a regular expression, case ignored).".into(),
         obj(json!({"text": s("Text to find"), "path": s("Folder to search"), "pattern": s("Only file names matching this, for example *.rs")}), &["text"])),
        ("write_file".into(), "Create a file or replace all of it. To change part of a file use edit_file.".into(),
         obj(json!({"path": s("Path"), "content": s("The whole new content")}), &["path", "content"])),
        ("edit_file".into(), "Replace one exact piece of text in a file. `find` must occur exactly once, so include enough lines around it.".into(),
         obj(json!({"path": s("Path"), "find": s("Exact text to replace"), "replace": s("New text")}), &["path", "find", "replace"])),
        ("run_command".into(), format!("Run a command in the project folder with {} and return its output. It can't answer questions typed at it.", if cfg!(windows) { "Windows PowerShell 5.1 (no && or ||)" } else { "sh" }),
         obj(json!({"command": s("The command"), "timeout_seconds": n("Stops it after this long. Default 120, at most 600")}), &["command"])),
        ("read_page".into(), "Read a web page or a text file from the internet. Give the address as the user or a page wrote it, don't guess one.".into(),
         obj(json!({"url": s("The full address, starting with https://")}), &["url"])),
        ("weigh_options".into(), "Show the user a real choice between approaches and which one you take. Use it only when there are two or more sensible ways and the choice matters.".into(),
         obj(json!({"question": s("What is being decided"),
            "options": {"type": "array", "items": obj(json!({"title": s("The option in a few words"), "score": n("How good it is here, 0 to 100")}), &["title", "score"])},
            "choice": n("Index of the option you take, from 0"), "reason": s("Why, in one sentence")}), &["question", "options", "choice", "reason"])),
    ]
}

pub fn text<'a>(v: &'a Value, k: &str) -> &'a str { v[k].as_str().unwrap_or("") }

pub fn clip(s: &str, max: usize) -> String {
    if s.len() <= max { return s.into(); }
    // keep both ends: errors are usually at the end
    let (mut a, mut b) = (max * 2 / 3, s.len() - max / 3);
    while !s.is_char_boundary(a) { a -= 1 }
    while !s.is_char_boundary(b) { b += 1 }
    format!("{}\n[... {} characters left out ...]\n{}", &s[..a], b - a, &s[b..])
}

/// The real path, with `..` and links resolved even when the file doesn't exist yet, and whether it is inside `root`.
pub fn resolve(root: &Path, path: &str) -> (PathBuf, bool) {
    let mut abs = PathBuf::new();
    for c in root.join(path).components() {
        match c { Component::ParentDir => { abs.pop(); } Component::CurDir => {} c => abs.push(c) }
    }
    let inside = real(&abs).starts_with(real(root));
    (abs, inside)
}
fn real(abs: &Path) -> PathBuf {
    let (mut base, mut rest) = (abs.to_path_buf(), vec![]);
    loop {
        if let Ok(p) = base.canonicalize() { break rest.iter().rev().fold(p, |p: PathBuf, x: &std::ffi::OsString| p.join(x)); }
        match base.file_name() { Some(n) => rest.push(n.to_owned()), None => break abs.to_path_buf() }
        base.pop();
    }
}

#[derive(PartialEq, Debug)]
pub enum Need { Nothing, Edit, Run, Outside, Web }

/// The user's own skills and plugins: the AI is told about them, so it may read them.
pub fn is_extra(root: &Path, path: &str) -> bool { ["skills", "plugins"].iter().any(|d| resolve(&crate::config::home().join(d), &resolve(root, path).0.to_string_lossy()).1) }
/// What a call needs from the user before it may run.
pub fn need(root: &Path, name: &str, a: &Value) -> Need {
    match name {
        "run_command" => Need::Run,
        "weigh_options" => Need::Nothing,
        "read_page" => Need::Web,
        // skills and plugins tell the AI to read their own files
        "read_file" | "list_files" | "search_files" if is_extra(root, text(a, "path")) => Need::Nothing,
        _ if !resolve(root, text(a, "path")).1 => Need::Outside,
        "write_file" | "edit_file" => Need::Edit,
        _ => Need::Nothing,
    }
}

/// Reject bad arguments with a message the model can act on.
pub fn validate(name: &str, a: &Value) -> Result<(), String> {
    let (_, _, schema) = specs().into_iter().find(|s| s.0 == name).ok_or_else(|| format!("There is no tool called {name}."))?;
    if !a.is_object() { return Err("The arguments were not valid JSON. Send the call again.".into()); }
    for r in schema["required"].as_array().unwrap() {
        let r = r.as_str().unwrap();
        if a[r].is_null() { return Err(format!("`{r}` is missing.")); }
    }
    for (k, v) in a.as_object().unwrap() {
        let ok = match schema["properties"][k]["type"].as_str() {
            Some("string") => v.is_string(), Some("integer") => v.is_number() || v.is_null(), Some("array") => v.is_array(), _ => true,
        };
        if !ok { return Err(format!("`{k}` has the wrong type.")); }
    }
    Ok(())
}

/// Lines that change, found by trimming what both sides share at the start and end.
pub fn diff(old: &str, new: &str) -> Value {
    let (o, n): (Vec<_>, Vec<_>) = (old.lines().collect(), new.lines().collect());
    let pre = o.iter().zip(&n).take_while(|(a, b)| a == b).count();
    let post = o[pre..].iter().rev().zip(n[pre..].iter().rev()).take_while(|(a, b)| a == b).count();
    let (del, add) = (&o[pre..o.len() - post], &n[pre..n.len() - post]);
    let mut lines: Vec<Value> = vec![];
    for l in &o[pre.saturating_sub(2)..pre] { lines.push(json!([" ", l])) }
    for l in del.iter().take(60) { lines.push(json!(["-", l])) }
    for l in add.iter().take(120) { lines.push(json!(["+", l])) }
    for l in o[o.len() - post..].iter().take(2) { lines.push(json!([" ", l])) }
    json!({"start": pre.saturating_sub(2) + 1, "removed": del.len(), "added": add.len(), "lines": lines, "cut": del.len() > 60 || add.len() > 120})
}

fn read_text(p: &Path) -> Result<String, String> {
    let b = fs::read(p).map_err(|e| format!("Can't read {}: {e}", p.display()))?;
    String::from_utf8(b).map_err(|_| format!("{} is not a UTF-8 text file.", p.display()))
}

/// The file's content before and after an edit or write, without touching the disk.
pub fn planned(root: &Path, name: &str, a: &Value) -> Result<(PathBuf, String, String), String> {
    let p = resolve(root, text(a, "path")).0;
    if name == "write_file" {
        let old = if p.exists() { read_text(&p)? } else { String::new() };
        return Ok((p, old, text(a, "content").into()));
    }
    let old = read_text(&p)?;
    let (mut find, mut rep) = (text(a, "find").to_string(), text(a, "replace").to_string());
    if find.is_empty() { return Err("`find` is empty.".into()); }
    if old.contains("\r\n") && !find.contains('\r') {
        find = find.replace('\n', "\r\n");
        rep = rep.replace("\r\n", "\n").replace('\n', "\r\n");
    }
    match old.matches(&find).count() {
        1 => { let new = old.replacen(&find, &rep, 1); Ok((p, old, new)) }
        0 => Err("That text isn't in the file. Read the file again and copy the text exactly.".into()),
        n => Err(format!("That text occurs {n} times. Include more of the lines around it.")),
    }
}

fn wild(pat: &str, name: &str) -> bool {
    let (pat, name) = (pat.to_lowercase(), name.to_lowercase());
    if !pat.contains('*') { return pat.is_empty() || name.contains(&pat); }
    let parts: Vec<&str> = pat.split('*').collect();
    let Some(mut rest) = name.strip_prefix(parts[0]) else { return false };
    for p in &parts[1..parts.len() - 1] { match rest.find(p) { Some(i) => rest = &rest[i + p.len()..], None => return false } }
    rest.ends_with(parts[parts.len() - 1])
}

/// Visit files under `dir` until `f` returns false.
pub fn walk(dir: &Path, pat: &str, f: &mut dyn FnMut(&Path) -> bool) -> bool {
    let Ok(rd) = fs::read_dir(dir) else { return true };
    let mut es: Vec<_> = rd.flatten().collect();
    es.sort_by_key(|e| e.file_name());
    for e in es {
        let (name, Ok(t)) = (e.file_name().to_string_lossy().into_owned(), e.file_type()) else { continue };
        if t.is_dir() { if !SKIP.contains(&name.as_str()) && !walk(&e.path(), pat, f) { return false } }
        else if t.is_file() && wild(pat, &name) && !f(&e.path()) { return false }
    }
    true
}

/// Get a page as text. The user approved one address, so a redirect may not lead into their own network.
fn page(url: &str) -> Result<String, String> {
    use crate::api;
    let mut url = url.trim().to_string();
    let local = api::is_local(&url);
    for _ in 0..6 {
        if !url.starts_with("https://") && !url.starts_with("http://") { return Err("The address should start with https://".into()) }
        let r = match api::agent().get(&url).timeout(Duration::from_secs(30)).set("accept", "text/html, text/plain, application/json, */*;q=0.5").call() {
            Ok(r) => r,
            Err(ureq::Error::Status(c, _)) => return Err(format!("The page answered with error {c}.")),
            Err(e) => return Err(format!("Couldn't reach the page: {e}")),
        };
        if r.status() >= 300 {
            let to = r.header("location").unwrap_or("").to_string();
            let origin = url.splitn(4, '/').take(3).collect::<Vec<_>>().join("/");
            url = if to.contains("://") { to } else if let Some(t) = to.strip_prefix("//") { format!("https://{t}") } else if to.starts_with('/') { origin + &to } else { return Err("The page moved to an address that can't be read.".into()) };
            if api::is_local(&url) && !local { return Err("The page leads to an address on your own network, so it wasn't opened.".into()) }
            continue;
        }
        let kind = r.content_type().to_string();
        if !(kind.starts_with("text/") || ["json", "xml", "javascript"].iter().any(|k| kind.contains(k))) { return Err(format!("This is not a text page ({kind}).")) }
        let mut b = vec![];
        r.into_reader().take(4_000_000).read_to_end(&mut b).map_err(|e| format!("The page stopped partway: {e}"))?;
        let t = String::from_utf8_lossy(&b).into_owned();
        return Ok(if kind.contains("html") { plain(&t) } else { t });
    }
    Err("The page keeps redirecting.".into())
}

/// The readable text of an HTML page, with the addresses of its links.
fn plain(html: &str) -> String {
    let (mut out, mut rest, mut link) = (String::new(), html, String::new());
    let lower = html.to_ascii_lowercase(); // same byte positions
    while let Some(i) = rest.find('<') {
        out += &rest[..i];
        rest = &rest[i..];
        if rest.starts_with("<!--") { rest = rest.find("-->").map_or("", |j| &rest[j + 3..]); continue }
        let Some(j) = rest.find('>') else { break };
        let tag = &rest[1..j];
        rest = &rest[j + 1..];
        let name = tag.trim_start_matches('/').split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("").to_ascii_lowercase();
        if ["script", "style", "svg", "noscript", "template", "head"].contains(&name.as_str()) {
            // scripts contain things that look like tags, so go straight to the end
            if !tag.starts_with('/') && !tag.ends_with('/') { rest = lower[html.len() - rest.len()..].find(&format!("</{name}")).map_or("", |k| &rest[k..]) }
            continue
        }
        match name.as_str() {
            "a" if tag.starts_with('/') => { if !link.is_empty() { out += &format!(" ({link})"); link.clear() } }
            "a" => link = tag.split("href=").nth(1).map(|h| { let q = h.chars().next().unwrap_or(' '); if q == '"' || q == '\'' { h[1..].split(q).next() } else { h.split_whitespace().next() }.unwrap_or("").to_string() }).filter(|h| h.starts_with("http")).unwrap_or_default(),
            "h1" | "h2" | "h3" | "h4" if !tag.starts_with('/') => out += "\n\n# ",
            "li" if !tag.starts_with('/') => out += "\n- ",
            "td" | "th" => out += " ",
            "p" | "div" | "br" | "tr" | "h1" | "h2" | "h3" | "h4" | "pre" | "section" | "article" | "ul" | "ol" | "table" => out.push('\n'),
            _ => {}
        }
    }
    out += rest;
    for (a, b) in [("&nbsp;", " "), ("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&#39;", "'"), ("&#x27;", "'"), ("&amp;", "&")] { out = out.replace(a, b) }
    let mut text = String::new();
    for l in out.lines().map(str::trim) { if !(l.is_empty() && (text.is_empty() || text.ends_with("\n\n"))) { text += l; text.push('\n') } }
    text.trim_end().into()
}

pub struct Ctx<'a> { pub root: &'a Path, pub stopped: &'a dyn Fn() -> bool, pub output: &'a dyn Fn(&str) }

pub fn run(cx: &Ctx, name: &str, a: &Value) -> Result<String, String> {
    let at = |k| resolve(cx.root, text(a, k)).0;
    let rel = |p: &Path| p.strip_prefix(cx.root).unwrap_or(p).to_string_lossy().replace('\\', "/");
    let pat = text(a, "pattern").rsplit(['/', '\\']).next().unwrap_or("");
    match name {
        "read_file" => {
            let t = read_text(&at("path"))?;
            let total = t.lines().count();
            let start = a["start"].as_u64().unwrap_or(1).max(1) as usize;
            let n = a["lines"].as_u64().unwrap_or(2000).clamp(1, 2000) as usize;
            let part: Vec<&str> = t.lines().skip(start - 1).take(n).collect();
            let head = if part.len() < total { format!("[lines {start} to {} of {total}]\n", start + part.len().max(1) - 1) } else { String::new() };
            Ok(head + &clip(&part.join("\n"), MAX_READ))
        }
        "list_files" => {
            let mut out = vec![];
            let all = walk(&at("path"), pat, &mut |p| { out.push(rel(p)); out.len() < 500 && !(cx.stopped)() });
            if out.is_empty() { return Ok("No files.".into()); }
            Ok(out.join("\n") + if all { "" } else { "\n[only the first 500 files]" })
        }
        "search_files" => {
            let (q, mut out, mut hits) = (text(a, "text").to_lowercase(), String::new(), 0);
            if q.is_empty() { return Err("`text` is empty.".into()); }
            walk(&at("path"), pat, &mut |p| {
                if fs::metadata(p).map(|m| m.len() > 2_000_000).unwrap_or(true) { return true }
                if let Ok(t) = fs::read_to_string(p) {
                    for (i, l) in t.lines().enumerate().filter(|(_, l)| l.to_lowercase().contains(&q)) {
                        out += &format!("{}:{}: {}\n", rel(p), i + 1, l.trim().chars().take(240).collect::<String>());
                        hits += 1;
                        if hits >= 200 { out += "[only the first 200 matches]"; return false }
                    }
                }
                !(cx.stopped)()
            });
            Ok(if hits == 0 { "No matches.".into() } else { out })
        }
        "write_file" | "edit_file" => {
            let (p, _, new) = planned(cx.root, name, a)?;
            if let Some(d) = p.parent() { fs::create_dir_all(d).map_err(|e| e.to_string())?; }
            fs::write(&p, new).map_err(|e| format!("Can't write {}: {e}", p.display()))?;
            Ok("Saved.".into())
        }
        "run_command" => {
            let secs = a["timeout_seconds"].as_u64().unwrap_or(120).clamp(1, 600);
            let cmd = text(a, "command");
            let mut c = if cfg!(windows) {
                let mut c = Command::new("powershell");
                c.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command",
                    &format!("[Console]::OutputEncoding=[Text.Encoding]::UTF8; {cmd}\n$ubok = $?; if ($null -ne $LASTEXITCODE) {{ exit $LASTEXITCODE }}; if (-not $ubok) {{ exit 1 }}")]);
                c
            } else { let mut c = Command::new("sh"); c.args(["-c", cmd]); c };
            hide(&mut c);
            let mut child = c.current_dir(cx.root).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| format!("Couldn't start the command: {e}"))?;
            let (tx, rx) = mpsc::channel::<Vec<u8>>();
            for mut r in [Box::new(child.stdout.take().unwrap()) as Box<dyn Read + Send>, Box::new(child.stderr.take().unwrap())] {
                let tx = tx.clone();
                std::thread::spawn(move || { let mut b = [0; 4096]; while let Ok(n @ 1..) = r.read(&mut b) { if tx.send(b[..n].to_vec()).is_err() { break } } });
            }
            drop(tx);
            let (t0, mut out, mut end) = (Instant::now(), Vec::new(), None);
            let mut take = |b: Vec<u8>| { (cx.output)(&String::from_utf8_lossy(&b)); if out.len() < 4_000_000 { out.extend(b) } };
            let code = loop {
                if let Ok(b) = rx.recv_timeout(Duration::from_millis(40)) { take(b) }
                if let Ok(Some(s)) = child.try_wait() {
                    // a background process can keep the pipe open, so don't wait for it to close
                    while let Ok(b) = rx.recv_timeout(Duration::from_millis(80)) { take(b) }
                    break s.code();
                }
                if (cx.stopped)() { end = Some("Stopped by the user.".to_string()) }
                else if t0.elapsed().as_secs() >= secs { end = Some(format!("Stopped after {secs} seconds.")) }
                if end.is_some() { kill_tree(child.id()); let _ = child.wait(); break None }
            };
            let out = clip(String::from_utf8_lossy(&out).replace("\r\n", "\n").trim_end(), MAX_OUT);
            match (end, code) {
                (Some(e), _) => Err(format!("{out}\n{e}")),
                (_, Some(0)) => Ok(if out.is_empty() { "Done, no output.".into() } else { out }),
                (_, c) => Err(format!("{out}\nExit code {}", c.unwrap_or(-1))),
            }
        }
        "read_page" => {
            let (tx, rx) = mpsc::channel();
            let url = text(a, "url").to_string();
            std::thread::spawn(move || { let _ = tx.send(page(&url)); });
            loop {
                if (cx.stopped)() { return Err("Stopped by the user.".into()) }
                match rx.recv_timeout(Duration::from_millis(50)) { Ok(r) => return r.map(|t| clip(&t, MAX_READ)), Err(mpsc::RecvTimeoutError::Timeout) => {} Err(_) => return Err("The page couldn't be read.".into()) }
            }
        }
        "weigh_options" => Ok("Shown. Go ahead with your choice.".into()),
        _ => Err(format!("There is no tool called {name}.")),
    }
}

/// No console window flashing up behind the app.
pub fn hide(_c: &mut Command) {
    #[cfg(windows)]
    { use std::os::windows::process::CommandExt; _c.creation_flags(0x0800_0000); }
    #[cfg(unix)]
    { use std::os::unix::process::CommandExt; _c.process_group(0); }
}

pub fn kill_tree(pid: u32) {
    let mut c = if cfg!(windows) { let mut c = Command::new("taskkill"); c.args(["/T", "/F", "/PID", &pid.to_string()]); c }
        else { let mut c = Command::new("kill"); c.args(["-9", "--", &format!("-{pid}")]); c };
    hide(&mut c);
    let _ = c.stdout(Stdio::null()).stderr(Stdio::null()).status();
}

#[cfg(test)]
mod tests {
    use super::*;
    fn dir(n: &str) -> PathBuf { let d = std::env::temp_dir().join(format!("ub-test-{n}-{}", std::process::id())); let _ = fs::remove_dir_all(&d); fs::create_dir_all(&d).unwrap(); d }
    fn go(d: &Path, n: &str, a: Value) -> Result<String, String> { run(&Ctx { root: d, stopped: &|| false, output: &|_| {} }, n, &a) }

    #[test]
    fn web_pages_become_text() {
        let t = plain("<html><head><title>x</title></head><body><script>if (a<b) x()</script><h1>Hi &amp; bye</h1><p>One <a href=\"https://a.example/\">link</a></p><ul><li>a</li><li>b</li></ul><!-- no --></body>");
        assert_eq!(t, "# Hi & bye\n\nOne link (https://a.example/)\n\n- a\n- b");
        assert!(page("file:///etc/passwd").is_err());
    }
    #[test]
    fn paths_outside_the_folder_need_permission() {
        let d = dir("paths");
        assert_eq!(need(&d, "read_file", &json!({"path": "a/b.txt"})), Need::Nothing);
        assert_eq!(need(&d, "read_file", &json!({"path": "a/../../x"})), Need::Outside);
        assert_eq!(need(&d, "write_file", &json!({"path": if cfg!(windows) { "C:\\Windows\\x" } else { "/etc/x" }})), Need::Outside);
        assert_eq!(need(&d, "edit_file", &json!({"path": "x"})), Need::Edit);
        // same prefix, different folder
        let twin = format!("../{}2/x", d.file_name().unwrap().to_string_lossy());
        assert_eq!(need(&d, "read_file", &json!({"path": twin})), Need::Outside);
    }
    #[test]
    fn edits_are_exact_and_keep_windows_line_ends() {
        let d = dir("edit");
        fs::write(d.join("a.txt"), "one\r\ntwo\r\nthree\r\ntwo\r\n").unwrap();
        assert!(go(&d, "edit_file", json!({"path": "a.txt", "find": "two", "replace": "x"})).unwrap_err().contains("2 times"));
        assert!(go(&d, "edit_file", json!({"path": "a.txt", "find": "nope", "replace": "x"})).is_err());
        go(&d, "edit_file", json!({"path": "a.txt", "find": "one\ntwo", "replace": "1\n2"})).unwrap();
        assert_eq!(fs::read_to_string(d.join("a.txt")).unwrap(), "1\r\n2\r\nthree\r\ntwo\r\n");
    }
    #[test]
    fn search_list_and_wildcards() {
        let d = dir("search");
        fs::create_dir_all(d.join("node_modules")).unwrap();
        fs::write(d.join("node_modules/x.rs"), "Needle").unwrap();
        fs::write(d.join("a.rs"), "x\nneedle here").unwrap();
        assert_eq!(go(&d, "search_files", json!({"text": "NEEDLE", "pattern": "**/*.rs"})).unwrap(), "a.rs:2: needle here\n");
        assert_eq!(go(&d, "list_files", json!({})).unwrap(), "a.rs");
        assert!(wild("*.test.ts", "a.test.ts") && !wild("*.ts", "a.tsx") && wild("a*c*e", "abcde"));
    }
    #[test]
    fn commands_report_output_failure_and_timeout() {
        let d = dir("cmd");
        assert_eq!(go(&d, "run_command", json!({"command": "echo hi"})).unwrap(), "hi");
        assert!(go(&d, "run_command", json!({"command": "exit 3"})).unwrap_err().contains("Exit code 3"));
        let t = Instant::now();
        assert!(go(&d, "run_command", json!({"command": "sleep 30", "timeout_seconds": 2})).unwrap_err().contains("after 2 seconds"));
        assert!(t.elapsed().as_secs() < 15);
    }
    #[test]
    fn diff_shows_only_what_changed() {
        let v = diff("a\nb\nc\nd", "a\nB\nc\nd");
        assert_eq!((v["removed"].as_u64(), v["added"].as_u64()), (Some(1), Some(1)));
        assert_eq!(v["lines"], json!([[" ", "a"], ["-", "b"], ["+", "B"], [" ", "c"], [" ", "d"]]));
    }
    #[test]
    fn bad_arguments_are_refused() {
        assert!(validate("read_file", &json!({})).is_err());
        assert!(validate("read_file", &json!({"path": 3})).is_err());
        assert!(validate("write_file", &Value::Null).is_err());
        assert!(validate("read_file", &json!({"path": "a", "start": 2})).is_ok());
    }
}

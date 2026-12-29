#![windows_subsystem = "windows"]
//! The window: a system webview showing ui/index.html, joined to the engine by JSON messages.
use serde_json::{json, Value};
use std::{borrow::Cow, path::{Path, PathBuf}, sync::Arc};
use tao::{dpi::{LogicalSize, PhysicalPosition, PhysicalSize}, event::{Event, WindowEvent}, event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy}, window::{Theme, UserAttentionType, WindowBuilder}};
use unrealbreaks::{agents, api::{self, File}, config::{self, Connection, Kind, Model, PRESETS}, engine::{self, Answer, Engine, Sink}, os, plugins::{self, Skill}};
use wry::{http::Response, DragDropEvent, WebContext, WebViewBuilder};

const PAGE: &str = include_str!("../../ui/index.html");
const CSP: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; font-src 'self'; img-src 'self' data:; base-uri 'none'; form-action 'none'";

type Proxy = EventLoopProxy<Value>;

fn serve(path: &str) -> Response<Cow<'static, [u8]>> {
    let (mime, body): (&str, &'static [u8]) = match path {
        "/" => ("text/html; charset=utf-8", PAGE.as_bytes()),
        "/bricolage.woff2" => ("font/woff2", include_bytes!("../../ui/fonts/bricolage.woff2")),
        "/inter.woff2" => ("font/woff2", include_bytes!("../../ui/fonts/inter.woff2")),
        _ => return Response::builder().status(404).body(Cow::Borrowed(&b""[..])).unwrap(),
    };
    Response::builder().header("content-type", mime).header("content-security-policy", CSP).body(Cow::Borrowed(body)).unwrap()
}

fn ours(url: &str) -> bool { url.starts_with("http://ub.localhost/") || url.starts_with("ub://localhost") }

fn state(eng: &Engine) -> Value {
    let cfg = eng.cfg.lock().unwrap().clone();
    let mut c = serde_json::to_value(&cfg).unwrap();
    // the page learns whether a key exists, never the key
    for x in c["connections"].as_array_mut().unwrap() { x["hasKey"] = json!(config::key(x["id"].as_str().unwrap()).is_some()); }
    let chats = engine::list_chats();
    let status = eng.pool.status();
    let one = |s: &Skill| json!({"name": s.name, "description": s.description, "from": s.from, "on": !cfg.skills_off.contains(&s.name)});
    let ps: Vec<_> = plugins::plugins(&cfg).iter().map(|p| { let (n, e) = status.get(&p.name).cloned().unwrap_or_default();
        json!({"name": p.name, "description": p.description, "on": p.on, "skills": p.skills.len(), "servers": p.servers.len(), "tools": n, "error": e}) }).collect();
    let theirs: serde_json::Map<_, _> = cfg.projects.iter().map(|p| (p.clone(), plugins::project_skills(Path::new(p)).iter().map(one).collect::<Value>())).filter(|(_, v)| v != &json!([])).collect();
    let gone: Vec<_> = cfg.projects.iter().chain(chats.iter().filter_map(|c| c.folder.as_ref())).filter(|p| !Path::new(p).is_dir()).collect();
    json!({"t": "state", "cfg": c, "gone": gone, "chats": chats, "running": eng.running(), "prompts": config::prompts(), "skills": plugins::all_skills(&cfg).iter().map(one).collect::<Vec<_>>(), "projectSkills": theirs, "plugins": ps, "own": !config::instructions(&config::home()).is_empty(),
        "home": config::home(), "projects_dir": cfg.projects_dir(), "version": env!("CARGO_PKG_VERSION"), "repo": env!("CARGO_PKG_REPOSITORY"), "os": std::env::consts::OS,
        "presets": PRESETS.iter().map(|p| json!({"name": p.name, "kind": p.kind, "url": p.url, "page": p.key_page})).collect::<Vec<_>>()})
}

fn load_file(path: &Path) -> Result<File, String> {
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let ext = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    let b = std::fs::read(path).map_err(|e| format!("Couldn't read {name}: {e}"))?;
    let img = match ext.as_str() { "png" => "image/png", "jpg" | "jpeg" => "image/jpeg", "gif" => "image/gif", "webp" => "image/webp", _ => "" };
    if !img.is_empty() {
        if b.len() > 5_000_000 { return Err(format!("{name} is over 5 MB, which is more than most AIs accept.")); }
        use base64::Engine;
        return Ok(File { name, mime: img.into(), data: base64::engine::general_purpose::STANDARD.encode(b) });
    }
    if b.len() > 400_000 { return Err(format!("{name} is over 400 KB. Open its folder as the project instead, so the AI can read the parts it needs.")); }
    String::from_utf8(b).map(|data| File { name: name.clone(), mime: "text/plain".into(), data }).map_err(|_| format!("{name} isn't a text file or an image."))
}

fn connect(eng: &Engine, m: &Value) -> Result<Value, String> {
    let s = |k: &str| m[k].as_str().unwrap_or("").trim().to_string();
    let c = if let "claude" | "codex" = s("account").as_str() {
        let id = s("account");
        if agents::status(&id) != "ready" { return Err("Sign in first, then try again.".into()); }
        if id == "claude" { Connection { id, name: "Claude Code".into(), kind: Kind::ClaudeCode, base_url: String::new(), models: agents::claude_models() } }
        else { Connection { id, name: "Codex".into(), kind: Kind::Codex, base_url: String::new(), models: agents::codex_models()? } }
    } else {
        let kind = if s("kind") == "anthropic" { Kind::Anthropic } else { Kind::Openai };
        let name = s("name");
        if name.is_empty() { return Err("Give this connection a name.".into()); }
        let base_url = api::clean_url(kind, &s("url"))?;
        let id = if s("id").is_empty() { eng.cfg.lock().unwrap().id_for(&name, &base_url) } else { s("id") };
        let old = eng.cfg.lock().unwrap().conn(&id).cloned();
        // a saved key is only reused for the address it was entered for
        let key = if !s("key").is_empty() { Some(s("key")) } else if old.as_ref().is_some_and(|o| api::host(&o.base_url) == api::host(&base_url)) { config::key(&id) } else { None };
        let mut c = Connection { id, name, kind, base_url, models: vec![] };
        c.models = api::models(&c, key.as_deref()).map_err(|e| e.explain(&c))?;
        let typed = s("model");
        if !typed.is_empty() && !c.models.iter().any(|x| x.id == typed) { c.models.insert(0, Model::named(&typed, &typed)); }
        if c.models.is_empty() { return Ok(json!({"t": "connect_model"})); }
        match key { Some(k) => config::set_key(&c.id, &k)?, None => config::delete_key(&c.id) }
        c
    };
    let r = json!({"t": "connected", "name": c.name, "count": c.models.len()});
    eng.change(|cfg| { cfg.put(c); Ok(()) })?;
    Ok(r)
}

/// Turn a plugin on or off, and say whether its tools work.
fn switch(eng: &Arc<Engine>, sink: &Sink, name: &str, on: bool) -> Result<(), String> {
    eng.change(|c| { c.plugins.retain(|p| p != name); if on { c.plugins.push(name.into()) } Ok(()) })?;
    eng.pool.retry(name);
    sink(state(eng));
    let cfg = eng.cfg.lock().unwrap().clone();
    eng.pool.tools(&cfg, &|| false);
    sink(state(eng));
    if let Some((_, Some(e))) = eng.pool.status().remove(name).filter(|_| on) { return Err(format!("{name} is on, but its tools don't work yet. {e}")) }
    Ok(())
}

fn handle(eng: &Arc<Engine>, sink: &Sink, m: Value) -> Result<(), String> {
    let s = |k: &str| m[k].as_str().unwrap_or("");
    let push = || sink(state(eng));
    let chats = || sink(json!({"t": "chats", "chats": engine::list_chats()}));
    // a path inside a chat's folder, as the reply named it
    let file = || -> Result<PathBuf, String> { Ok(engine::Chat::load(s("chat"))?.root().ok_or("This chat has no folder.")?.join(s("path"))) };
    match s("cmd") {
        "state" => { eng.reload(); push() }
        "send" | "retry" => {
            let mut files = vec![];
            for f in m["files"].as_array().into_iter().flatten() {
                files.push(match f["path"].as_str() { Some(p) => load_file(Path::new(p))?, None => serde_json::from_value(f.clone()).map_err(|e| e.to_string())? });
            }
            eng.send(s("chat"), m["folder"].as_str().map(String::from), s("text"), files, m["plan"] == true, s("cmd") == "retry")?;
            chats();
        }
        "stop" => eng.stop(s("chat")),
        "answer" => eng.answer(s("chat"), s("id"), match s("a") { "yes" => Answer::Yes, "always" => Answer::Always, _ => Answer::No }),
        "open" => eng.open(s("chat"))?,
        "delete" => { eng.delete(s("chat"))?; chats() }
        "rename" => { engine::change_meta(s("chat"), |c| c.title = s("title").trim().chars().take(120).collect())?; chats() }
        "pin" => { engine::change_meta(s("chat"), |c| c.pinned = m["on"] == true)?; chats() }
        "search" => sink(json!({"t": "found", "q": s("q"), "ids": engine::search(s("q"))})),
        "branch" => { let id = eng.branch(s("chat"), m["drop"].as_u64().unwrap_or(0) as usize)?; chats(); sink(json!({"t": "branched", "chat": id})) }
        "undo" => { let r = eng.undo(s("chat"))?; sink(json!({"t": "undone", "chat": s("chat"), "s": r})) }
        "export" => {
            let c = engine::Chat::load(s("chat"))?;
            let p = config::home().join("outputs").join(format!("{}.md", config::safe_name(&c.title).unwrap_or("chat".into())));
            config::write_atomic(&p, &c.markdown()).map_err(|e| format!("Couldn't write the file: {e}"))?;
            os::reveal(&p)?;
        }
        "reveal" => { let p = file()?; os::reveal(if s("path").is_empty() && !p.is_dir() { return Err("There are no files in this chat yet.".into()) } else { &p })? }
        "openFile" => { let p = file()?; if os::opens(&p) && p.is_file() { os::open(p.as_os_str())? } else { os::reveal(&p)? } }
        "place" => {
            let h = config::home();
            let p = match s("which") { "outputs" => h.join("outputs"), "prompts" => h.join("prompts"), "skills" => h.join("skills"), "plugins" => h.join("plugins"), "projects" => eng.cfg.lock().unwrap().projects_dir(), "path" => s("path").into(), _ => h };
            os::reveal(&p)?;
        }
        "connect" => { sink(connect(eng, &m).unwrap_or_else(|e| json!({"t": "connect_error", "s": e}))); push() }
        "disconnect" => { eng.change(|c| { c.remove(s("id")); Ok(()) })?; config::delete_key(s("id")); push() }
        "refresh" => {
            let c = eng.cfg.lock().unwrap().conn(s("id")).cloned().ok_or("That connection is gone.")?;
            let ms = match c.kind { Kind::ClaudeCode => agents::claude_models(), Kind::Codex => agents::codex_models()?, _ => api::models(&c, config::key(&c.id).as_deref()).map_err(|e| e.explain(&c))? };
            eng.change(|cfg| { if let Some(x) = cfg.connections.iter_mut().find(|x| x.id == c.id) { if !ms.is_empty() { x.models = ms } } Ok(()) })?;
            push();
        }
        "select" => {
            eng.change(|c| {
                c.connection = s("connection").into();
                c.model = s("model").into();
                if let Some(x) = c.connections.iter_mut().find(|x| x.id == s("connection")) { if !x.models.iter().any(|m| m.id == s("model")) { x.models.push(Model::named(s("model"), s("model"))) } }
                Ok(())
            })?;
            push();
        }
        "set" => {
            const OPEN: &[&str] = &["approval", "effort", "instructions_on", "compact", "outputs", "send_key", "steps_open", "sound", "accent", "seams", "calm", "zoom"];
            if !OPEN.contains(&s("key")) { return Err("Unknown setting.".into()) }
            eng.change(|c| { let mut v = serde_json::to_value(&*c).unwrap(); v[s("key")] = m["value"].clone(); *c = serde_json::from_value(v).map_err(|e| e.to_string())?; c.zoom = c.zoom.clamp(70, 160); Ok(()) })?;
            push();
        }
        "project" => { eng.change(|c| { match m["path"].as_str() { Some(p) => c.open_project(p), None => c.folder = None } Ok(()) })?; push() }
        "newProject" => {
            let name = config::safe_name(s("name")).ok_or("That name can't be used for a folder. Try another one.")?;
            let p = eng.cfg.lock().unwrap().projects_dir().join(name);
            std::fs::create_dir_all(&p).map_err(|e| format!("Couldn't make the folder: {e}"))?;
            let p = p.to_string_lossy().into_owned();
            eng.change(|c| { c.open_project(&p); Ok(()) })?;
            push();
            sink(json!({"t": "folder", "path": p}));
        }
        "removeProject" => {
            for c in engine::list_chats().iter().filter(|c| c.folder.as_deref() == Some(s("path"))) { eng.delete(&c.id)? }
            eng.change(|c| { c.projects.retain(|p| p != s("path")); if c.folder.as_deref() == Some(s("path")) { c.folder = None } Ok(()) })?;
            push();
        }
        "folder" => if let Some(p) = rfd::FileDialog::new().set_title("Choose a project folder").pick_folder() {
            let p = p.to_string_lossy().into_owned();
            eng.change(|c| { c.open_project(&p); Ok(()) })?;
            push();
            sink(json!({"t": "folder", "path": p}));
        },
        "projectsDir" => if let Some(p) = rfd::FileDialog::new().set_title("Where should new projects go?").pick_folder() { eng.change(|c| { c.projects_dir = Some(p.to_string_lossy().into_owned()); Ok(()) })?; push() },
        "files" => for p in rfd::FileDialog::new().set_title("Attach files").pick_files().unwrap_or_default() { attach(sink, &p)? },
        "instructions" => { let d = m["path"].as_str().map(PathBuf::from).unwrap_or_else(config::home); sink(json!({"t": "instructions", "path": m["path"], "text": config::instructions(&d)})) }
        "saveInstructions" => config::set_instructions(&m["path"].as_str().map(PathBuf::from).unwrap_or_else(config::home), s("text"))?,
        "savePrompt" => {
            let name = config::safe_name(&s("name").trim_start_matches('/').split_whitespace().collect::<Vec<_>>().join("-")).ok_or("Give the prompt a name.")?;
            config::write_atomic(&config::home().join("prompts").join(format!("{name}.md")), s("text")).map_err(|e| format!("Couldn't save the prompt: {e}"))?;
            push();
        }
        "add" | "addFolder" => {
            let r = if s("cmd") == "add" { plugins::add_git(s("url")) } else { match rfd::FileDialog::new().set_title("Choose a skill or plugin folder").pick_folder() { Some(p) => plugins::add_folder(&p, None), None => return Ok(()) } };
            match r { Ok((kind, name)) => { push(); sink(json!({"t": "added", "kind": kind, "name": name})) } Err(e) => sink(json!({"t": "add_error", "s": e})) }
        }
        "addServer" => match plugins::add_server(s("name"), s("target"), s("token")) {
            Ok(name) => { sink(json!({"t": "added", "kind": "server", "name": name})); switch(eng, sink, &name, true)? }
            Err(e) => sink(json!({"t": "add_error", "s": e})),
        },
        "skill" => { eng.change(|c| { c.skills_off.retain(|x| x != s("name")); if m["on"] != true { c.skills_off.push(s("name").into()) } Ok(()) })?; push() }
        "plugin" => switch(eng, sink, s("name"), m["on"] == true)?,
        "removeSkill" => { let r = plugins::remove_skill(s("name")); push(); r? }
        "removePlugin" => { let _ = switch(eng, sink, s("name"), false); let r = plugins::remove_plugin(s("name")); push(); r? }
        "space" => {
            let h = config::home();
            sink(json!({"t": "space", "chats": os::size(&h.join("chats")), "outputs": os::size(&h.join("outputs")), "cache": os::size(&h.join("webview"))}));
        }
        "clearChats" => { for c in engine::list_chats() { if !eng.running().contains(&c.id) { eng.delete(&c.id)? } } push() }
        "accounts" => sink(json!({"t": "accounts", "claude": agents::status("claude"), "codex": agents::status("codex")})),
        "signin" => agents::sign_in(s("which"), false)?,
        "url" => os::open_url(s("url"))?,
        #[cfg(feature = "selftest")]
        "selftest" => { println!("{}", s("line")); if m["exit"].is_i64() { std::process::exit(m["exit"].as_i64().unwrap() as i32) } }
        _ => {}
    }
    Ok(())
}

fn attach(sink: &Sink, p: &Path) -> Result<(), String> {
    let f = load_file(p)?;
    sink(json!({"t": "file", "path": p, "name": f.name}));
    Ok(())
}

/// macOS gets copy, paste and quit shortcuts only through a menu.
#[cfg(target_os = "macos")]
fn menu() -> muda::Menu {
    use muda::{Menu, PredefinedMenuItem as P, Submenu};
    let app = Submenu::with_items("UnrealBreaks", true, &[&P::about(None, None), &P::separator(), &P::hide(None), &P::hide_others(None), &P::show_all(None), &P::separator(), &P::quit(None)]);
    let edit = Submenu::with_items("Edit", true, &[&P::undo(None), &P::redo(None), &P::separator(), &P::cut(None), &P::copy(None), &P::paste(None), &P::select_all(None)]);
    let win = Submenu::with_items("Window", true, &[&P::minimize(None), &P::fullscreen(None), &P::close_window(None)]);
    let m = Menu::new();
    for s in [app, edit, win].into_iter().flatten() { let _ = m.append(&s); }
    m.init_for_nsapp();
    m
}

fn fail(msg: &str) -> ! {
    rfd::MessageDialog::new().set_level(rfd::MessageLevel::Error).set_title("UnrealBreaks").set_description(msg).show();
    std::process::exit(1)
}

fn main() {
    os::login_path();
    #[cfg(target_os = "linux")]
    // WebKitGTK shows an empty window with NVIDIA's own driver unless this is off
    if Path::new("/proc/driver/nvidia/version").exists() && std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() { std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1") }

    let el = EventLoopBuilder::<Value>::with_user_event().build();
    let proxy: Proxy = el.create_proxy();
    let sink: Sink = { let p = std::sync::Mutex::new(proxy); Arc::new(move |v| { let _ = p.lock().unwrap().send_event(v); }) };
    let eng = Engine::new(sink.clone()).unwrap_or_else(|e| fail(&e));
    let (saved, zoom) = { let c = eng.cfg.lock().unwrap(); (c.window, c.zoom) };

    let mut wb = WindowBuilder::new().with_title("UnrealBreaks").with_inner_size(LogicalSize::new(1240.0, 820.0)).with_min_inner_size(LogicalSize::new(560.0, 480.0))
        .with_theme(Some(Theme::Dark)).with_visible(false);
    if let Some([x, y, w, h, max]) = saved {
        wb = wb.with_inner_size(PhysicalSize::new(w.max(400), h.max(300))).with_maximized(max == 1);
        // the screen it was on may be gone
        let on = |m: &tao::monitor::MonitorHandle| { let (p, s) = (m.position(), m.size()); x + 60 > p.x && x + 60 < p.x + s.width as i32 && y >= p.y - 10 && y + 20 < p.y + s.height as i32 };
        if el.available_monitors().any(|m| on(&m)) { wb = wb.with_position(PhysicalPosition::new(x, y)); }
    }
    let window = wb.build(&el).unwrap_or_else(|e| fail(&format!("Couldn't open a window: {e}")));
    #[cfg(target_os = "macos")]
    let _menu = menu();
    #[cfg(windows)]
    {
        use tao::platform::windows::{IconExtWindows, WindowExtWindows};
        window.set_window_icon(tao::window::Icon::from_resource(1, None).ok());
        let color: u32 = 0x000e1012; // the title bar takes the side panel's clay, written blue-green-red
        unsafe { windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(window.hwnd() as _, 35, &color as *const _ as _, 4); }
    }

    let mut ctx = WebContext::new(Some(config::home().join("webview")));
    let (e2, s2, s3, e3) = (eng.clone(), sink.clone(), sink.clone(), eng.clone());
    let view = WebViewBuilder::new_with_web_context(&mut ctx)
        .with_background_color((14, 13, 12, 255))
        .with_custom_protocol("ub".into(), |_, r| serve(r.uri().path()))
        .with_navigation_handler(|u| { let ok = ours(&u); if !ok { let _ = os::open_url(&u); } ok })
        .with_new_window_req_handler(|u, _| { let _ = os::open_url(&u); wry::NewWindowResponse::Deny })
        .with_drag_drop_handler(move |e| {
            match e {
                DragDropEvent::Enter { .. } => s3(json!({"t": "drag", "on": true})),
                DragDropEvent::Leave => s3(json!({"t": "drag", "on": false})),
                DragDropEvent::Drop { paths, .. } => {
                    s3(json!({"t": "drag", "on": false}));
                    let (sink, eng) = (s3.clone(), e3.clone());
                    std::thread::spawn(move || for p in paths {
                        let r = if p.is_dir() {
                            let p = p.to_string_lossy().into_owned();
                            eng.change(|c| { c.open_project(&p); Ok(()) }).map(|_| { sink(state(&eng)); sink(json!({"t": "folder", "path": p})) })
                        } else { attach(&sink, &p) };
                        if let Err(e) = r { sink(json!({"t": "toast", "s": e})) }
                    });
                }
                _ => {}
            }
            true
        })
        .with_ipc_handler(move |r| {
            if !ours(&r.uri().to_string()) { return }
            let Ok(m) = serde_json::from_str::<Value>(r.body()) else { return };
            let (eng, sink) = (e2.clone(), s2.clone());
            // off the window's thread, so nothing slow can freeze it
            std::thread::spawn(move || if let Err(e) = handle(&eng, &sink, m) { sink(json!({"t": "toast", "s": e})) });
        })
        .with_url("ub://localhost/");
    #[cfg(windows)]
    let view = { use wry::WebViewBuilderExtWindows; view.with_browser_accelerator_keys(false) };
    #[cfg(feature = "selftest")]
    let view = view.with_initialization_script(include_str!("../../tests/window.js"));
    #[cfg(target_os = "linux")]
    let view = { use {tao::platform::unix::WindowExtUnix, wry::WebViewBuilderExtUnix}; view.build_gtk(window.default_vbox().expect("the window's box")) };
    #[cfg(not(target_os = "linux"))]
    let view = view.build(&window);
    let view = view.unwrap_or_else(|e| fail(&if cfg!(windows) { format!("UnrealBreaks needs Microsoft's WebView2 Runtime, which is part of Windows 11.\nGet it from https://go.microsoft.com/fwlink/p/?LinkId=2124703\n\n{e}") } else { format!("Couldn't start the web view: {e}") }));
    let mut zoomed = 100;
    let mut set_zoom = move |view: &wry::WebView, z: u32| if z != zoomed && view.zoom(z as f64 / 100.0).is_ok() { zoomed = z };
    set_zoom(&view, zoom);

    let mut closed = false;
    el.run(move |ev, _, flow| {
        *flow = ControlFlow::Wait;
        match ev {
            Event::UserEvent(v) => {
                let t = v["t"].as_str().unwrap_or("");
                if t == "state" {
                    if !window.is_visible() { window.set_visible(true); window.set_focus(); }
                    set_zoom(&view, v["cfg"]["zoom"].as_u64().unwrap_or(100) as u32);
                }
                if matches!(t, "ask" | "idle") && !window.is_focused() { window.request_user_attention(Some(UserAttentionType::Informational)); }
                let _ = view.evaluate_script(&format!("UB({v})"));
                if t == "idle" { let _ = view.evaluate_script(&format!("UB({})", json!({"t": "chats", "chats": engine::list_chats()}))); }
            }
            Event::WindowEvent { event: WindowEvent::Focused(on), .. } => {
                #[cfg(windows)]
                { use wry::{MemoryUsageLevel, WebViewExtWindows}; let _ = view.set_memory_usage_level(if window.is_minimized() && !on { MemoryUsageLevel::Low } else { MemoryUsageLevel::Normal }); }
                // chats and connections may have changed in the terminal meanwhile
                if on { let _ = view.evaluate_script("window.UB && UB({t:'focus'})"); }
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => *flow = ControlFlow::Exit,
            // also reached by Quit in the macOS menu
            Event::LoopDestroyed if !closed => {
                closed = true;
                eng.stop_all();
                let max = window.is_maximized();
                if !window.is_minimized() {
                    let old = eng.cfg.lock().unwrap().window;
                    let (p, s) = (window.outer_position().unwrap_or_default(), window.inner_size());
                    let now = match old { Some(o) if max => [o[0], o[1], o[2], o[3], 1], _ if max => [p.x.max(0), p.y.max(0), 1240, 820, 1], _ => [p.x, p.y, s.width as i32, s.height as i32, 0] };
                    if old != Some(now) { let _ = eng.change(|c| { c.window = Some(now); Ok(()) }); }
                }
                window.set_visible(false);
                // a moment for replies to save and end their programs
                for _ in 0..60 { if eng.running().is_empty() { break } std::thread::sleep(std::time::Duration::from_millis(50)); }
                eng.pool.close();
            }
            _ => {}
        }
    });
}

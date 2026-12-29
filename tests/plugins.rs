//! Skills and plugins against real MCP servers. Needs Node.js, like tests/window.mjs.
use serde_json::json;
use std::{fs, io::{BufRead, BufReader}, path::Path, process::{Command, Stdio}, sync::atomic::{AtomicBool, Ordering::SeqCst}, time::{Duration, Instant}};
use unrealbreaks::{agents, config::{self, Config}, plugins::{self, Pool}};

/// One test, because UB_HOME is shared by the whole process.
#[test]
fn skills_and_plugins() {
    let h = std::env::temp_dir().join(format!("ub-test-plugins-{}", std::process::id()));
    let _ = fs::remove_dir_all(&h);
    std::env::set_var("UB_HOME", &h);
    std::env::set_var("UB_TEST_GREETING_SRC", "hello");
    config::ensure_home().unwrap();
    let mut cfg = Config::default();

    // skills: the sample, one that is added, the project's own
    let from = h.join("from").join("pdf");
    let put = |p: &Path, t: &str| { fs::create_dir_all(p.parent().unwrap()).unwrap(); fs::write(p, t).unwrap() };
    put(&from.join("SKILL.md"), "---\nname: pdf\ndescription: Works with PDF files\n---\nRun ${CLAUDE_SKILL_DIR}/go.py");
    put(&from.join("go.py"), "print(1)");
    assert_eq!(plugins::add_folder(&from, None).unwrap(), ("skill", "pdf".into()));
    assert!(plugins::add_folder(&from, None).unwrap_err().contains("already"));
    assert!(plugins::add_folder(&h.join("outputs"), None).is_err());
    let proj = h.join("proj");
    put(&proj.join(".agents/skills/pdf/SKILL.md"), "---\nname: pdf\ndescription: The project's way\n---\nOther");
    let names = |v: Vec<plugins::Skill>| v.into_iter().map(|s| format!("{}:{}", s.name, s.from)).collect::<Vec<_>>();
    assert_eq!(names(plugins::skills(&cfg, None)), ["new-skill:", "pdf:"]);
    assert_eq!(names(plugins::skills(&cfg, Some(&proj))), ["pdf:project", "new-skill:"]);
    let all = plugins::skills(&cfg, None);
    let t = plugins::expand("/PDF merge these", &all).unwrap();
    assert!(t.contains("go.py") && t.ends_with("merge these") && !t.contains("${"), "{t}");
    assert_eq!(plugins::expand("/usr/bin is a path", &all).unwrap(), "/usr/bin is a path");
    assert!(plugins::skill_tool(&all).unwrap().1.contains("- pdf: Works with PDF files"));
    cfg.skills_off = vec!["pdf".into()];
    assert_eq!(names(plugins::skills(&cfg, None)), ["new-skill:"]);
    plugins::remove_skill("pdf").unwrap();
    assert!(!h.join("skills/pdf").exists() && h.join("skills/new-skill").exists());

    // from Git: a whole collection, and one folder of it. Git is told to find the address on this disk.
    if let Some(git) = agents::find("git") {
        let repo = h.join("from").join("repo");
        put(&repo.join("skills/one/SKILL.md"), "---\nname: one\ndescription: First\n---\n1");
        put(&repo.join("skills/two/SKILL.md"), "---\nname: two\ndescription: Second\n---\n2");
        for a in [&["init", "-q", "-b", "main"][..], &["add", "."], &["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "commit", "-q", "-m", "x"]] { assert!(Command::new(&git).args(a).current_dir(&repo).status().unwrap().success()) }
        std::env::set_var("GIT_CONFIG_COUNT", "1");
        std::env::set_var("GIT_CONFIG_KEY_0", format!("url.{}.insteadOf", repo.display().to_string().replace('\\', "/")));
        std::env::set_var("GIT_CONFIG_VALUE_0", "https://git.example/a/repo");
        assert_eq!(plugins::add_git("https://git.example/a/repo/tree/main/skills/two").unwrap(), ("skill", "two".into()));
        assert_eq!(plugins::add_git("https://git.example/a/repo/").unwrap(), ("skill", "repo".into()));
        assert!(plugins::add_git("https://git.example/a/repo/tree/main/nothing").is_err());
        assert_eq!(names(plugins::skills(&cfg, None)), ["new-skill:", "one:", "two:"]);
        assert!(fs::read_dir(h.join("plugins")).unwrap().next().is_none(), "the download is cleaned up");
        for n in ["one", "two", "two"] { plugins::remove_skill(n).unwrap() }
    }

    // a web page: follows a redirect on the same computer
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let at = format!("http://{}", l.local_addr().unwrap());
    std::thread::spawn(move || for mut c in l.incoming().flatten() {
        let mut q = String::new();
        BufReader::new(c.try_clone().unwrap()).read_line(&mut q).unwrap();
        let r = if q.contains("/old") { "HTTP/1.1 302 Found\r\nlocation: /new\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_string() }
            else if q.contains("/img") { "HTTP/1.1 200 OK\r\ncontent-type: image/png\r\ncontent-length: 1\r\nconnection: close\r\n\r\nx".into() }
            else { let b = "<title>t</title><h1>Hello</h1><script>1<2</script>"; format!("HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{b}", b.len()) };
        std::io::Write::write_all(&mut c, r.as_bytes()).unwrap();
        let _ = c.shutdown(std::net::Shutdown::Write);
        let _ = std::io::Read::read(&mut c, &mut [0; 4096]);
    });
    let cx = unrealbreaks::tools::Ctx { root: &h, stopped: &|| false, output: &|_| {} };
    let get = |p: &str| unrealbreaks::tools::run(&cx, "read_page", &json!({"url": format!("{at}{p}")}));
    assert!(get("/old").unwrap().contains("# Hello") && !get("/new").unwrap().contains("1<2"));
    assert!(get("/img").unwrap_err().contains("not a text page"));

    // a plugin folder with a command and a server is off until it is turned on
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mcp.mjs");
    let from = h.join("from").join("tools");
    put(&from.join("commands/hi.md"), "---\ndescription: Says hi\n---\nSay hi to $ARGUMENTS");
    put(&from.join(".mcp.json"), &json!({"mcpServers": {"calc": {"command": "node", "args": [script, "strict"], "env": {"UB_TEST_GREETING": "${UB_TEST_GREETING_SRC}"}}}}).to_string());
    assert_eq!(plugins::add_folder(&from, None).unwrap().0, "plugin");
    let pool = Pool::default();
    assert!(plugins::plugins(&cfg)[0].skills.len() == 1 && pool.tools(&cfg, &|| false).0.is_empty() && plugins::skills(&cfg, None).len() == 1);
    if agents::find("node").is_none() { return println!("skipped: no Node.js") }
    cfg.plugins = vec!["tools".into()];
    assert!(plugins::expand("/hi Sam", &plugins::skills(&cfg, None)).unwrap().contains("Say hi to Sam"));

    // the other kinds of server
    let node = |mode: &str, port: u16| {
        let mut c = Command::new("node").arg(&script).args([mode, &port.to_string()]).stdout(Stdio::piped()).spawn().unwrap();
        let mut l = String::new();
        BufReader::new(c.stdout.take().unwrap()).read_line(&mut l).unwrap();
        c
    };
    let mut web = [node("new", 8171), node("old", 8172)];
    std::env::set_var("UB_KEY_PLUGIN_WEB_NEW_127_0_0_1", "test-token-1");
    std::env::set_var("UB_KEY_PLUGIN_WEB_OLD_127_0_0_1", "test-token-1");
    plugins::add_server("web new", "http://127.0.0.1:8171/mcp", "").unwrap();
    plugins::add_server("web old", "http://127.0.0.1:8172/mcp", "").unwrap();
    plugins::add_server("no key", "http://127.0.0.1:8172/mcp", "").unwrap();
    plugins::add_server("local", &format!("node \"{}\" new", script.display()), "").unwrap();
    assert!(plugins::add_server("bad", "http://example.com/mcp", "").is_err());
    cfg.plugins.extend(["web-new", "web-old", "local", "no-key"].map(String::from));
    let (tools, bad) = pool.tools(&cfg, &|| false);
    assert_eq!((tools.len(), bad.len()), (20, 1), "{bad:?}");
    assert!(bad[0].contains("no-key") && bad[0].contains("token"));
    let get = |n: &str| tools.iter().find(|t| t.name == n).unwrap_or_else(|| panic!("{n} in {:?}", tools.iter().map(|t| &t.name).collect::<Vec<_>>()));
    for s in ["calc", "web-new", "web-old", "local"] {
        assert_eq!(pool.call(get(&format!("{s}__add")), &json!({"a": 2, "b": 3}), &|| false).unwrap(), "5", "{s}");
        assert_eq!(pool.call(get(&format!("{s}__fail")), &json!({}), &|| false).unwrap_err(), "It broke");
    }
    assert!(get("calc__add").reads && !get("calc__fail").reads);
    assert_eq!(pool.call(get("calc__say_env"), &json!({}), &|| false).unwrap(), "hello root");

    // Stop works in the middle of a call, and a server that crashed is started again
    for s in ["calc", "web-new"] {
        let (stop, t0) = (AtomicBool::new(false), Instant::now());
        std::thread::scope(|x| { x.spawn(|| { std::thread::sleep(Duration::from_millis(300)); stop.store(true, SeqCst) }); assert!(pool.call(get(&format!("{s}__slow")), &json!({}), &|| stop.load(SeqCst)).is_err()) });
        assert!(t0.elapsed().as_secs() < 2);
        assert_eq!(pool.call(get(&format!("{s}__add")), &json!({"a": 1, "b": 1}), &|| false).unwrap(), "2");
    }
    assert!(pool.call(get("calc__die"), &json!({}), &|| false).unwrap_err().contains("stopped running"));
    assert_eq!(pool.call(get("calc__add"), &json!({"a": 1, "b": 1}), &|| false).unwrap(), "2");
    assert_eq!(pool.status()["tools"], (5, None));

    // turned off: gone
    cfg.plugins.clear();
    assert!(pool.tools(&cfg, &|| false).0.is_empty() && pool.status().is_empty());
    plugins::remove_plugin("tools").unwrap();
    assert!(!h.join("plugins/tools").exists());
    for w in &mut web { let _ = w.kill(); }
    let _ = fs::remove_dir_all(&h);
}

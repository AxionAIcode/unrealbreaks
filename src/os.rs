//! What differs between Windows, macOS and Linux: file managers, browsers, terminals and PATH.
use crate::tools;
use std::{path::Path, process::{Command, Stdio}};

fn start(mut c: Command) -> Result<(), String> {
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let mut child = c.spawn().map_err(|e| format!("Couldn't open it: {e}"))?;
    std::thread::spawn(move || child.wait()); // leaves no zombie behind on Unix
    Ok(())
}
#[allow(dead_code)]
fn cmd(name: &str, args: &[&std::ffi::OsStr]) -> Command { let mut c = Command::new(name); c.args(args); tools::hide(&mut c); c }

/// Start a program that keeps running when this one, or its terminal, ends.
pub fn launch(program: &Path) -> Result<(), String> { let mut c = Command::new(program); tools::hide(&mut c); start(c) }

/// Only web links: anything else could start a program.
pub fn open_url(url: &str) -> Result<(), String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) || url.contains(char::is_control) { return Ok(()) }
    open(url.as_ref())
}

/// Files that are safe to open with a double click. Scripts and programs are only ever shown in their folder.
pub fn opens(p: &Path) -> bool {
    const OK: &[&str] = &["html", "htm", "md", "txt", "csv", "json", "pdf", "png", "jpg", "jpeg", "gif", "webp", "svg", "docx", "xlsx", "pptx", "mp3", "wav", "mp4"];
    p.extension().is_some_and(|e| OK.contains(&e.to_string_lossy().to_lowercase().as_str()))
}

/// Open a folder, file or link with whatever the system uses for it.
pub fn open(what: &std::ffi::OsStr) -> Result<(), String> {
    #[cfg(windows)]
    return start(if Path::new(what).is_dir() { cmd("explorer", &[what]) } else { cmd("rundll32", &["url.dll,FileProtocolHandler".as_ref(), what]) });
    #[cfg(target_os = "macos")]
    return start(cmd("open", &[what]));
    #[cfg(not(any(windows, target_os = "macos")))]
    return start(cmd("xdg-open", &[what]));
}

/// Show a file selected in Explorer or Finder, or open its folder.
pub fn reveal(p: &Path) -> Result<(), String> {
    if !p.exists() { return Err("That file isn't there any more.".into()) }
    if p.is_dir() { return open(p.as_os_str()) }
    #[cfg(windows)]
    { use std::os::windows::process::CommandExt; let mut c = Command::new("explorer"); c.raw_arg(format!("/select,\"{}\"", p.display())); start(c) }
    #[cfg(target_os = "macos")]
    { start(cmd("open", &["-R".as_ref(), p.as_os_str()])) }
    #[cfg(not(any(windows, target_os = "macos")))]
    { open(p.parent().unwrap_or(p).as_os_str()) }
}

/// Run a program in a terminal window of its own.
pub fn in_terminal(program: &Path, args: &[&str]) -> Result<(), String> {
    #[cfg(windows)]
    { use std::os::windows::process::CommandExt; Command::new(program).args(args).creation_flags(0x10).spawn().map(|_| ()).map_err(|e| format!("Couldn't open a terminal: {e}")) }
    #[cfg(target_os = "macos")]
    {
        // Terminal opens .command files itself, so no permission to control other apps is needed
        use std::os::unix::fs::PermissionsExt;
        let q = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
        let line = std::iter::once(q(&program.to_string_lossy())).chain(args.iter().map(|a| q(a))).collect::<Vec<_>>().join(" ");
        let f = crate::config::home().join("sign-in.command");
        std::fs::write(&f, format!("#!/bin/sh\nexport PATH={}\n{line}\n", q(&std::env::var("PATH").unwrap_or_default())))
            .and_then(|_| std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o700))).map_err(|e| e.to_string())?;
        open(f.as_os_str())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        for (t, flag) in [("x-terminal-emulator", "-e"), ("gnome-terminal", "--"), ("konsole", "-e"), ("ptyxis", "--"), ("kitty", ""), ("alacritty", "-e"), ("foot", ""), ("xfce4-terminal", "-x"), ("xterm", "-e")] {
            if crate::agents::find(t).is_none() { continue }
            let mut c = Command::new(t);
            if !flag.is_empty() { c.arg(flag); }
            c.arg(program).args(args);
            tools::hide(&mut c);
            return start(c);
        }
        Err(format!("No terminal was found. Run this in one: {} {}", program.display(), args.join(" ")))
    }
}

/// An app started from the Dock or a menu gets a bare PATH, so tools like claude, node or git can't be found. Ask the login shell for the real one.
/// Call this before any thread is started.
#[cfg(unix)]
pub fn login_path() {
    if std::env::var_os("TERM").is_none() { read_login_path() } // a terminal already has it
}
#[cfg(unix)]
fn read_login_path() {
    use std::{io::Read, time::{Duration, Instant}};
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
    let mut c = Command::new(shell);
    c.args(["-ilc", "printf '\\n<ub>%s</ub>' \"$PATH\""]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    tools::hide(&mut c);
    let Ok(mut child) = c.spawn() else { return };
    let t = Instant::now();
    while matches!(child.try_wait(), Ok(None)) {
        if t.elapsed() > Duration::from_secs(3) { tools::kill_tree(child.id()); let _ = child.wait(); return }
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut s = String::new();
    let _ = child.stdout.take().unwrap().take(100_000).read_to_string(&mut s);
    if let Some(p) = s.rsplit_once("<ub>").and_then(|(_, p)| p.split_once("</ub>")).map(|(p, _)| p).filter(|p| p.contains('/')) {
        // fish prints its list with spaces only when unquoted, so this is colon separated in every common shell
        std::env::set_var("PATH", format!("{p}:{}", std::env::var("PATH").unwrap_or_default()));
    }
}
#[cfg(not(unix))]
pub fn login_path() {}

/// Bytes used by a folder.
pub fn size(p: &Path) -> u64 {
    std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| match e.file_type() {
        Ok(t) if t.is_dir() => size(&e.path()),
        Ok(t) if t.is_file() => e.metadata().map(|m| m.len()).unwrap_or(0),
        _ => 0,
    }).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_documents_open_with_a_click() {
        assert!(opens(Path::new("a/page.HTML")) && opens(Path::new("x.png")));
        for bad in ["run.exe", "a.bat", "a.sh", "a.command", "a.lnk", "a.desktop", "a.js", "a", "page.html.exe"] { assert!(!opens(Path::new(bad)), "{bad}"); }
    }
    #[cfg(unix)]
    #[test]
    fn the_login_shell_gives_a_path() { read_login_path(); assert!(std::env::var("PATH").unwrap().contains("/bin")); }
}

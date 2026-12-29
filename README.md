<p align="center"><img src="installer/icon-mac.png" width="112" alt=""></p>
<h1 align="center">UnrealBreaks</h1>
<p align="center"><b>Bring your own AI. Watch it think.</b><br>One small app for every AI you use, as a window and in the terminal.</p>
<p align="center"><a href="https://github.com/AxionAIcode/unrealbreaks/releases/latest"><img src="docs/install.svg" width="340" alt="Click here to install"></a></p>
<p align="center"><b>👉 <a href="https://github.com/AxionAIcode/unrealbreaks/releases/latest">Click here to install</a></b> on Windows 10, Windows 11 or Linux. It's free. Mac is coming soon.<br>Pick your computer on the next page, then open the file you downloaded.</p>
<p align="center">
<a href="https://github.com/AxionAIcode/unrealbreaks/releases/latest"><img src="https://img.shields.io/github/v/release/AxionAIcode/unrealbreaks?color=e2b46b&label=download" alt="Latest release"></a>
<a href="https://github.com/AxionAIcode/unrealbreaks/actions/workflows/ci.yml"><img src="https://github.com/AxionAIcode/unrealbreaks/actions/workflows/ci.yml/badge.svg" alt="Tests"></a>
<img src="https://img.shields.io/badge/Windows%20%7C%20macOS%20%7C%20Linux-302b26" alt="Windows, macOS, Linux">
<a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-302b26" alt="MIT license"></a>
</p>

![Opus 5.6 fixes a wrong total: it reads the files, asks before changing one line, asks before running the test, and explains what was wrong](docs/work.gif)

Most AI apps show you a spinner and then an answer. This one shows you the work. Your problem breaks into pieces: what it read, the exact lines it wants to change, the command it wants to run. You say yes or no. Then it all snaps back together into one answer.

And it's *your* AI. UnrealBreaks doesn't sell you a model or a subscription. Plug in what you already have:

- **An API key.** Anthropic, OpenAI, OpenRouter, Google Gemini, DeepSeek, Z.ai, Groq, xAI, Mistral, or anything else that speaks the OpenAI or Anthropic format. Paste the key and the base URL, done.
- **A model on your own computer.** Ollama, LM Studio, llama.cpp. No internet needed.
- **An account you already have.** It can drive the Claude Code or Codex installed on your computer, with its own sign-in. UnrealBreaks never sees the login. [Read this first](#accounts).

It's written in Rust, there's no Electron in it, and the Windows installer is about 1 MB. Yes, one.

## The good stuff

### Decide how hard it thinks

Quick question? Low. Ugly bug at 2 am? Drag it to Max and let it cook. You only see the levels your model really has.

![The effort picker: a gold crack with a stop for every level, and a hexagon that breaks open further as you go up](docs/effort.gif)

### Teach it once, use it forever

Skills are plain text files that tell the AI how you like things done. Type `/` and go. Plugins hand it real tools through MCP, and they stay off until you say so.

![Turning on a plugin in settings, then starting a skill by typing a slash](docs/skills.gif)

### Make it yours

Six colors, four text sizes, and cracks in the background that catch the light under your pointer. Not into the moving stuff? One switch calms it all down.

![The accent color changing across the whole app](docs/look.gif)

<sub>All clips are the real app with Claude Opus 5.6, connected through Claude Code. No scripted replies, no speeding up.</sub>

### And the rest

- **You're the boss.** It asks before every edit, every command and anything outside your folder. **Plan** mode changes nothing at all. **Undo** puts back the files a reply changed (with API keys and local models).
- **Projects.** Open any folder and keep its chats together, with its own instructions in `AGENTS.md`.
- **Files without a project.** Ask for a file in any chat and it lands in that chat's own folder.
- **Branch a chat** from any reply when you want to try another way.
- **Don't wait.** Type your next message while it's still working on the last one.
- **Web pages.** It can read one, after asking.
- **Saved prompts**, search, pinning, export, attachments by drag and drop.

## Install

Grab the file for your system from [**Releases**](https://github.com/AxionAIcode/unrealbreaks/releases/latest).

| System | File | Then |
|---|---|---|
| Windows 10, 11 | `…-windows-setup.exe` | Run it. No administrator rights needed. If your Windows 10 lacks Microsoft's WebView2, setup adds it. There is also a portable zip. |
| macOS 11 or newer (coming soon) | `…-mac.dmg` | Drag UnrealBreaks to Applications. For the terminal: `sudo ln -s /Applications/UnrealBreaks.app/Contents/MacOS/ub /usr/local/bin/ub` |
| Debian 13, Ubuntu 22.04 or newer | `….deb` | `sudo apt install ./unrealbreaks_*.deb` |
| Other Linux with WebKitGTK 4.1 | `….tar.gz` | Unpack it and run `./install.sh` |

The downloads are not signed with a paid certificate yet, so Windows and macOS warn the first time. On Windows choose **More info**, **Run anyway**. On macOS open **System Settings**, **Privacy & Security**, **Open Anyway**. `SHA256SUMS.txt` lets you check a download.

The programs take about 3 to 6 MB. The window uses the web view your system already has, so expect 170 to 280 MB of memory while it is open, like a few browser tabs. The terminal version needs a few MB.

## Live in the terminal?

Same app, same chats, same settings. It's called `ub`.

```
ub connect             connect an AI
ub                     chat in this folder
ub "why does it fail"  one answer; piped text is added
ub -c                  go on with the latest chat here
ub effort high         how long the model thinks
ub skills              the skills you have; start one with /name
ub plugins             list, add, turn on or off, remove
ub --help              everything else
```

Start something in the window, finish it over there. They share everything.

## Skills and plugins

**A skill** is a folder with a `SKILL.md`, in the open [Agent Skills](https://agentskills.io) format. Put it in `.unrealbreaks/skills`, or add it in Settings from a folder or a Git address. Skills work with every AI you connect. A project can bring its own in `.agents/skills` or `.claude/skills`.

**A plugin** is a folder in `.unrealbreaks/plugins` with any of these, in the layout Claude Code plugins use:

| | |
|---|---|
| `.mcp.json` | MCP servers that give the AI tools, local or remote |
| `skills/` | skills |
| `commands/` | prompts, one `.md` file each |

You can also add a single MCP server by its address or command. A plugin stays off until you turn it on, because it can run programs on your computer. The AI asks before it uses a plugin's tool.

Limits: remote servers that need a browser sign-in don't work yet, only those that take a token or nothing. Other parts of Claude Code plugins, such as hooks and agents, are ignored. Claude Code and Codex accounts use the plugins you set up in those programs.

## Your data

Everything is in one folder, `.unrealbreaks` in your user folder. It stays if you uninstall.

| | |
|---|---|
| `outputs/` | files made in chats without a project, and exported chats |
| `projects/` | projects you make in the app |
| `prompts/` | saved prompts, one text file each |
| `skills/`, `plugins/` | skills and plugins, one folder each |
| `AGENTS.md` | your instructions for every chat |
| `chats/`, `config.json`, `webview/` | chats, settings, browser cache |

API keys are not in there. They are in the Windows Credential Manager, the macOS Keychain, or your Linux keyring (GNOME Keyring, KWallet, KeePassXC). On a server without one, set `UB_KEY_OPENAI` for the connection named OpenAI, and so on.

Messages and files go only to the AI you pick, and to plugins you turn on when you approve their tools. No tracking. Approved commands run with your own rights: there is no sandbox. More in [SECURITY.md](SECURITY.md).

## Accounts

The account option starts the official program on your computer, unchanged, and you sign in there. Whether your plan allows using it through another app is up to its provider, and that can change. Check the terms of [Anthropic](https://www.anthropic.com/legal/consumer-terms) or [OpenAI](https://openai.com/policies/) first. An API key is always the safe choice. UnrealBreaks is not affiliated with any AI provider.

## Build it, break it, send a pull request

You need [Rust](https://rustup.rs). `.\build.ps1` on Windows, `./build.sh` on macOS and Linux. The whole interface is one HTML file with no build step, so changing the look takes about a minute. [CONTRIBUTING.md](CONTRIBUTING.md) has the details, the tests and a map of the code.

Found a bug or want something added? [Open an issue](https://github.com/AxionAIcode/unrealbreaks/issues). If you like it, a star helps other people find it.

## License

[MIT](LICENSE), so do what you want with it. Fonts: Bricolage Grotesque and Inter, SIL Open Font License. Everything else inside: [THIRD-PARTY.txt](THIRD-PARTY.txt).

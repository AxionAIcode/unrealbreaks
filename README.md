<h1 align="center">UnrealBreaks</h1>
<p align="center">One small app for all your AIs, as a window and in the terminal. Windows, macOS and Linux.</p>

![A chat in which the AI breaks a bug into pieces, weighs two fixes and edits the file](docs/chat.png)

UnrealBreaks has no AI of its own. You connect yours:

- **API key and base URL**: Anthropic, OpenAI, OpenRouter, Google Gemini, DeepSeek, Z.ai, Groq, xAI, Mistral, or any address that speaks the OpenAI or Anthropic format.
- **A model on your computer**: Ollama, LM Studio, llama.cpp.
- **An account, without a key**: runs the Claude Code or Codex you have installed, with its own sign-in and limits. UnrealBreaks never sees the login. See [the note below](#accounts).

## Install

Download the file for your system from this repository's **Releases**.

| System | File | Then |
|---|---|---|
| Windows 10, 11 | `…-windows-setup.exe` | Run it. No administrator rights needed. There is also a portable zip. |
| macOS 11 or newer | `…-mac.dmg` | Drag UnrealBreaks to Applications. For the terminal: `sudo ln -s /Applications/UnrealBreaks.app/Contents/MacOS/ub /usr/local/bin/ub` |
| Debian 13, Ubuntu 22.04 or newer | `….deb` | `sudo apt install ./unrealbreaks_*.deb` |
| Other Linux with WebKitGTK 4.1 | `….tar.gz` | Unpack it and run `./install.sh` |

The downloads are not signed with a paid certificate yet, so Windows and macOS warn the first time. On Windows choose **More info**, **Run anyway**. On macOS open **System Settings**, **Privacy & Security**, **Open Anyway**. `SHA256SUMS.txt` lets you check a download.

The programs take about 3 to 6 MB. The window uses the web view your system already has, so expect 170 to 280 MB of memory while it is open, like a few browser tabs. The terminal version needs a few MB.

## In the window

- **Projects**: make a project or open any folder, and keep its chats together. The AI reads files, edits them and runs commands there.
- **Files in any chat**: without a project, a chat puts what it makes in its own folder in Outputs. Click a file to open it, or show it in your file manager.
- **You decide**: it asks before every edit, every command and anything outside the folder, unless you change that. **Plan** changes nothing. **Undo** puts back the files a reply changed (with API keys and local models).
- **Effort**: choose how long the model thinks, next to the message box. You see the levels your model has, from Low to Max or Ultra.
- **Skills**: instructions the AI reads when a task needs them. Type `/` to start one yourself. [More below](#skills-and-plugins).
- **Plugins**: extra tools for the AI, through MCP servers.
- **Web pages**: the AI can read a page, after asking you.
- **Instructions**: your own for every chat, and one set per project, saved as `AGENTS.md`.
- **Saved prompts**: type `/` to use one.
- Branch a chat from any reply, or write your next message while the AI still works.
- Search, pin, rename and export chats, edit your last message, drop files or folders in, change text size, color, sound and motion.

## In the terminal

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

The window and the terminal share connections, settings and chats.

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

## Build it

Needs [Rust](https://rustup.rs). `.\build.ps1` on Windows, `./build.sh` on macOS and Linux. [CONTRIBUTING.md](CONTRIBUTING.md) has the details, the tests and a map of the code.

## License

[MIT](LICENSE). Fonts: Bricolage Grotesque and Inter, SIL Open Font License. Everything else inside: [THIRD-PARTY.txt](THIRD-PARTY.txt).

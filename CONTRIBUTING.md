# Contributing

Bug reports and small, focused pull requests are welcome. For a larger change, open an issue first.

## Build and run

You need [Rust](https://rustup.rs) and:

- **Windows**: the Visual C++ build tools
- **macOS**: `xcode-select --install`
- **Debian, Ubuntu**: `sudo apt install build-essential pkg-config libwebkit2gtk-4.1-dev libssl-dev libdbus-1-dev`

```
cargo run --bin UnrealBreaks     the window
cargo run --bin ub -- --help     the terminal
```

Set `UB_HOME` to an empty folder to keep your own chats and settings out of your tests.

## Test

```
cargo test
cargo build --features selftest --bin UnrealBreaks
node tests/window.mjs target/debug/UnrealBreaks
```

The last one opens the real window, clicks through it against a scripted provider and needs no key. `cargo test` tests plugins against `tests/mcp.mjs`, which also needs [Node](https://nodejs.org) 22; without it that test is skipped. GitHub runs all of this on Windows, macOS and Linux for every pull request.

## Where things are

| File | What it does |
|---|---|
| `src/engine.rs` | runs a chat: messages, tools, approvals, undo |
| `src/api.rs` | the OpenAI and Anthropic formats |
| `src/agents.rs` | drives an installed Claude Code or Codex |
| `src/tools.rs` | what an AI may do to files, and when it must ask |
| `src/plugins.rs` | skills, plugins and the MCP client |
| `src/config.rs` | the `.unrealbreaks` folder, settings, keys |
| `src/os.rs` | what differs between Windows, macOS and Linux |
| `src/bin/app.rs`, `ui/index.html` | the window; the page is one file with no build step |
| `src/bin/ub.rs` | the terminal |

Please keep it small: no new dependency for something a few lines can do, and a test for logic that can break. After changing dependencies, run `python installer/licenses.py`.

## Release

Set the version in `Cargo.toml`, commit, and push a tag such as `v0.1.0`. GitHub builds the packages for all systems and puts them in a draft release.

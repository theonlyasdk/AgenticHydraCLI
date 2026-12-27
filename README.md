# AgenticHydraCLI (`hydra`)

Fast agentic coding CLI written in Rust with a bright cyan TUI, multi-provider support, live streaming tools, and synchronized zero-flicker terminal rendering.

## Screenshots

| Startup and Slash Dropdown | Active Session and Media |
| --- | --- |
| ![Startup screen](docs/screenshots/startup.png) | ![Active session](docs/screenshots/chat-tools.png) |

| Provider Setup | Settings |
| --- | --- |
| ![Providers dialog](docs/screenshots/providers.png) | ![Settings dialog](docs/screenshots/config.png) |

## Install

Download `hydra.exe` from the [Releases](https://github.com/theonlyasdk/AgenticHydraCLI/releases) page, or build from source:

```powershell
cargo build --release
```

## Quick Start

```powershell
hydra
hydra --cwd C:\path\to\project --mode auto
hydra --import "C:\path\to\hydra-config.json"
hydra --continue
git diff | hydra -p "review this patch" --output-format json
```

## Tools

Built-in tools include `Read`, `Create`, `Edit`, `MultiEdit`, `ListDir`, `Grep`, `Glob`, `Bash`, `WebFetch`, `WebSearch`, `Delegate`, and any tools exposed by configured stdio MCP servers.

## Commands

| Command | Action |
| --- | --- |
| `/providers` | Configure API keys, base URLs, live model list, and connection tests |
| `/import [file]` | Import a Hydra mobile config JSON |
| `/model` | Browse and switch live models for the active provider |
| `/cd [dir]` | Switch active workspace directory with subfolder completion |
| `/config` | Searchable settings dialog |
| `/verbosity` | Cycle `high`, `medium`, and `low` tool call verbosity |
| `/mode` | Cycle `ask`, `auto`, `turbo`, and `plan` modes |
| `/compact` | Compact older conversation turns to save context |
| `/plan [goal]` | Draft a checklist and approve it for execution |
| `/commit` | Draft an agent-generated commit message from staged changes |
| `/diff` | Review session diffs and revert individual files |
| `/undo` | Revert the latest file edit |
| `/edit` | Load the last user prompt back into the composer and rewind |
| `/copy [code [n]]` | Copy the last assistant reply or a fenced code block |
| `/rewind` | Rewind or fork from an earlier prompt |
| `/fork` | Branch the current conversation into a new session |
| `/sessions` | Search and resume saved conversations |
| `/tasks` | View live and recent streaming shell commands |
| `/usage` | Token totals, 7-day sparkline, and per-model breakdown |
| `/context` | Token budget breakdown and tool output pruning |
| `/btw <question>` | Ask a side question in a floating popup |
| `/init` | Generate a starter `HYDRA.md` memory file |
| `/trust` | Trust the active workspace for `.hydra/settings.toml` hooks |
| `/verify [cmd]` | Auto-run check or test command after edits |
| `/mcp` | Inspect, probe, and invoke configured stdio MCP servers |
| `/export [md\|html\|json]` | Export the current session |
| `/split [diff\|tasks\|context\|off]` | Toggle docked right-hand side pane |

## Project Policy and Hooks

Place an optional `.hydra/settings.toml` inside a repo to define `deny_tools`, `allow_tools`, `deny_commands`, and `[hooks]` (`pre_tool_use`, `post_tool_use`, `on_turn_complete`). Global hooks can live under `[hooks]` in `%LOCALAPPDATA%\ASDK\AgenticHydraCLI\config.toml`. Project hooks execute only after running `/trust` inside that directory.

Detected API keys, bearer tokens, and private keys are redacted automatically from tool outputs before being sent to any provider.

## Shortcuts

- `Ctrl+K` Command palette
- `Ctrl+P` Providers and API keys
- `Ctrl+Y` Copy last assistant reply
- `Ctrl+V` Paste clipboard image as `[Image N]`, or cycle verbosity when no image is copied
- `Alt+V` Cycle tool call verbosity
- `Alt+Q` Pop the latest queued follow-up message back into the composer
- `Shift+Tab` Cycle permission mode

## License

MIT. Copyright (c) 2026 ASDK. See [LICENSE](LICENSE) for the full text.

# AgenticHydraCLI (`hydra`)

Fast agentic coding CLI written in Rust with a bright cyan TUI, multi-provider support, live streaming tools, and synchronized zero-flicker terminal rendering.

## Screenshots

| Startup and Slash Dropdown | Active Session and Media | Provider Setup |
| --- | --- | --- |
| ![Startup screen](docs/screenshots/startup.png) | ![Active session](docs/screenshots/chat-tools.png) | ![Providers dialog](docs/screenshots/providers.png) |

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
```

## Commands

| Command | Action |
| --- | --- |
| `/providers` | Configure API keys, base URLs, live model list, and connection tests |
| `/import [file]` | Import a Hydra mobile config JSON |
| `/model` | Browse and switch live models for the active provider |
| `/cd [dir]` | Switch active workspace directory with subfolder completion |
| `/config` | Searchable settings dialog |
| `/verbosity` | Toggle high and low tool call verbosity |
| `/mode` | Cycle `ask`, `auto`, `turbo`, and `plan` modes |
| `/plan [goal]` | Draft a checklist and approve it for execution |
| `/commit` | Draft an agent-generated commit message from staged changes |
| `/diff` | Review session diffs and revert individual files |
| `/undo` | Revert the latest file edit |
| `/rewind` | Rewind or fork from an earlier prompt |
| `/fork` | Branch the current conversation into a new session |
| `/sessions` | Search and resume saved conversations |
| `/tasks` | View live and recent streaming shell commands |
| `/usage` | Token totals, 7-day sparkline, and per-model breakdown |
| `/context` | Token budget breakdown and tool output pruning |
| `/btw <question>` | Ask a side question in a floating popup |
| `/init` | Generate a starter `HYDRA.md` memory file |
| `/verify [cmd]` | Auto-run check or test command after edits |
| `/mcp` | Inspect and probe configured stdio MCP servers |
| `/export [md\|html\|json]` | Export the current session |
| `/split [diff\|tasks\|context\|off]` | Toggle docked right-hand side pane |

## Shortcuts

- `Ctrl+K` Command palette
- `Ctrl+P` Providers and API keys
- `Ctrl+V` Paste clipboard image as `[Image N]`, or toggle verbosity when no image is copied
- `Alt+V` Toggle verbosity
- `Ctrl+O` Expand or collapse tool outputs, diffs, media, and thoughts
- `Ctrl+X` Remove last attached image
- `Shift+Tab` Cycle permission mode
- `Tab` Complete slash command, `/cd` subfolder, or `@file` mention
- `@` Search workspace files, `@git`, `@staged`, and `@errors`
- `Esc` Dismiss popup, cancel running turn, or close dialog

## Providers and Config

Built-in presets cover NVIDIA NIM, OpenRouter, OpenAI, Google Gemini, Groq, Anthropic Claude, and custom local OpenAI-compatible servers such as Ollama, LM Studio, and vLLM.

Config, sessions, usage, logs, and custom commands live at:

```text
%LOCALAPPDATA%\ASDK\AgenticHydraCLI\
```

API keys are stored in the OS keyring when available, with config and environment variable fallback.

Custom slash prompt commands can be added as markdown files under `.hydra\commands\*.md` using `{{args}}`, `{{cwd}}`, and `{{git}}`.

MCP stdio servers can be configured in `config.toml`:

```toml
[[mcp_servers]]
name = "github"
command = "npx"
args = ["-y", "@modelcontextprotocol/server-github"]
```

## License

MIT

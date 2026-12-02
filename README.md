# Arunex Dretro MCP (Rust)

Compiled single-binary Rust MCP server (`stdio` + `Streamable HTTP /mcp`) that connects **Codex** or **ChatGPT** directly to your local **Antigravity** instance.

## Build

```powershell
cargo build --release
```

Binary output: `target\release\arunex-dretro-mcp.exe`

## Capabilities

### Antigravity Agent & Conversation Tools
- `antigravity_send_task` — start a new Antigravity task, optionally wait for completion, and return the final reply + generated artifacts
- `antigravity_wait_conversation` — poll an existing task until `RUN_STATE_IDLE` and return summary, reply, and artifacts
- `antigravity_list_conversations` / `antigravity_get_conversation` — list and inspect conversations
- `antigravity_read_transcript` — inspect steps, tool calls, and model responses from `transcript.jsonl`
- `antigravity_update_conversation` / `antigravity_delete_conversation` (`confirm: true` required) — manage titles, pins, stars, archive, or deletion
- `antigravity_list_artifacts` / `antigravity_read_artifact` — inspect artifacts and scratch files safely inside a conversation brain directory
- `antigravity_list_plugins` — inspect active plugins, skills, and rule counts
- `antigravity_list_sessions` — list local disk sessions (newest first, including archived/offline sessions)
- `antigravity_list_task_logs` / `antigravity_read_task_log` — list and read background task logs for any session

### Scoped Workspace Tools (read-only, bounded to `--workspace` / `ANTIGRAVITY_WORKSPACE`)
- `workspace_read_file` — read line ranges
- `workspace_search` — search text across project files
- `workspace_git_status` — `git status --short` and `git diff --stat`

### Full File Access Tools (`fs_*`, unlocked by default in `stdio` unless `--workspace` is set, or pass `--allow-full-fs`)
- `fs_list_dir` / `fs_stat` — list directory contents and inspect file metadata
- `fs_read_file` / `fs_write_file` / `fs_edit_file` — read, create/overwrite/append, and exact substring edit files
- `fs_move_path` / `fs_delete_path` (`confirm: true` required) — move/rename or delete files and directories

### Windows Desktop Control Tools (`desktop_*`, enabled in `stdio` unless `--no-desktop`; in `http` pass `--allow-desktop`)
- `desktop_run_command` — run PowerShell or CMD commands with timeout
- `desktop_list_processes` / `desktop_kill_process` (`confirm: true` required) — inspect or terminate processes
- `desktop_list_windows` / `desktop_focus_window` — list open windows and bring a window to foreground
- `desktop_screenshot` — capture the virtual desktop screen to PNG (optional base64)
- `desktop_mouse` / `desktop_keyboard` / `desktop_clipboard` — native mouse move/click/scroll, SendKeys keyboard input, and clipboard read/write

### MCP Resources & Prompts
- **Resources**: `antigravity://conversations/recent`, `antigravity://plugins`, `antigravity://sessions/disk`
- **Prompts**: `delegate_task`, `review_workspace`

## Connection Setup

When launched from an Antigravity shell, `ANTIGRAVITY_LS_ADDRESS` and `ANTIGRAVITY_CSRF_TOKEN` are inherited automatically. Outside Antigravity, pass them via env vars, CLI flags (`--ls-address`, `--csrf-token`, `--workspace`), or `config.json` next to `arunex-dretro-mcp.exe`:

```json
{
  "lsAddress": "localhost:<port>",
  "csrfToken": "<your-csrf-token>",
  "workspaceRoot": "C:/path/to/your/project"
}
```

### 1. Codex (`stdio` in `~/.codex/config.toml`)

```toml
[mcp_servers.arunex-dretro-mcp]
command = "C:/Users/archa/.gemini/antigravity/scratch/antigravity-mcp-bridge-rs/target/release/arunex-dretro-mcp.exe"
args = ["--transport", "stdio", "--workspace", "C:/path/to/your/project"]

[mcp_servers.arunex-dretro-mcp.env]
ANTIGRAVITY_LS_ADDRESS = "localhost:<port>"
ANTIGRAVITY_CSRF_TOKEN = "<your-csrf-token>"
```

### 2. ChatGPT / Remote Streamable HTTP (`/mcp`)

```powershell
.\target\release\arunex-dretro-mcp.exe --transport http --host 127.0.0.1 --port 8765 --auth-token "<secret>" --workspace "C:\path\to\your\project"
```

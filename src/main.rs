use serde::Deserialize;
use serde_json::{json, Value};
use std::env;
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};
use tiny_http::{Header, Method, Response, Server};

const PROTOCOL_VERSION: &str = "2025-03-26";

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileConfig {
    ls_address: Option<String>,
    csrf_token: Option<String>,
    workspace_root: Option<String>,
    allow_full_fs: Option<bool>,
    allow_desktop: Option<bool>,
}

struct Settings {
    transport: String,
    host: String,
    port: u16,
    ls_address: String,
    csrf_token: String,
    auth_token: String,
    workspace_root: PathBuf,
    allow_full_fs: bool,
    allow_desktop: bool,
}

fn home_dir() -> PathBuf {
    env::var_os("USERPROFILE")
        .or_else(|| env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn parse_args() -> Settings {
    let mut transport = String::from("stdio");
    let mut host = String::from("127.0.0.1");
    let mut port: u16 = 8765;
    let mut ls_address = env::var("ANTIGRAVITY_LS_ADDRESS").unwrap_or_default();
    let mut csrf_token = env::var("ANTIGRAVITY_CSRF_TOKEN").unwrap_or_default();
    let mut auth_token = env::var("MCP_AUTH_TOKEN").unwrap_or_default();
    let mut workspace = env::var("ANTIGRAVITY_WORKSPACE").unwrap_or_default();
    let mut allow_full_fs_flag: Option<bool> = match env::var("MCP_ALLOW_FULL_FS").ok().as_deref() {
        Some("1") | Some("true") => Some(true),
        Some("0") | Some("false") => Some(false),
        _ => None,
    };
    let mut allow_desktop_flag: Option<bool> = match env::var("MCP_ALLOW_DESKTOP").ok().as_deref() {
        Some("1") | Some("true") => Some(true),
        Some("0") | Some("false") => Some(false),
        _ => None,
    };

    let args: Vec<String> = env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        let next = |idx: usize| args.get(idx + 1).cloned().unwrap_or_default();
        match args[i].as_str() {
            "--transport" => {
                transport = next(i);
                i += 2;
            }
            "--host" => {
                host = next(i);
                i += 2;
            }
            "--port" => {
                if let Ok(p) = next(i).parse::<u16>() {
                    port = p;
                }
                i += 2;
            }
            "--ls-address" => {
                ls_address = next(i);
                i += 2;
            }
            "--csrf-token" => {
                csrf_token = next(i);
                i += 2;
            }
            "--auth-token" => {
                auth_token = next(i);
                i += 2;
            }
            "--workspace" => {
                workspace = next(i);
                i += 2;
            }
            "--allow-full-fs" => {
                allow_full_fs_flag = Some(true);
                i += 1;
            }
            "--restrict-workspace" => {
                allow_full_fs_flag = Some(false);
                i += 1;
            }
            "--allow-desktop" => {
                allow_desktop_flag = Some(true);
                i += 1;
            }
            "--no-desktop" => {
                allow_desktop_flag = Some(false);
                i += 1;
            }
            _ => i += 1,
        }
    }

    if ls_address.is_empty() || csrf_token.is_empty() || workspace.is_empty() {
        if let Ok(exe) = env::current_exe() {
            let cfg_path = exe.with_file_name("config.json");
            if let Ok(raw) = fs::read_to_string(cfg_path) {
                if let Ok(cfg) = serde_json::from_str::<FileConfig>(&raw) {
                    if ls_address.is_empty() {
                        ls_address = cfg.ls_address.unwrap_or_default();
                    }
                    if csrf_token.is_empty() {
                        csrf_token = cfg.csrf_token.unwrap_or_default();
                    }
                    if workspace.is_empty() {
                        workspace = cfg.workspace_root.unwrap_or_default();
                    }
                    if allow_full_fs_flag.is_none() {
                        allow_full_fs_flag = cfg.allow_full_fs;
                    }
                    if allow_desktop_flag.is_none() {
                        allow_desktop_flag = cfg.allow_desktop;
                    }
                }
            }
        }
    }

    let workspace_explicit = !workspace.trim().is_empty();
    let workspace_root = if !workspace_explicit {
        env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
    } else {
        PathBuf::from(workspace.trim())
    };
    let workspace_root = fs::canonicalize(&workspace_root).unwrap_or(workspace_root);
    let allow_full_fs = allow_full_fs_flag.unwrap_or(transport != "http" && !workspace_explicit);
    let allow_desktop = allow_desktop_flag.unwrap_or(transport != "http");

    Settings {
        transport,
        host,
        port,
        ls_address: ls_address.trim().to_string(),
        csrf_token: csrf_token.trim().to_string(),
        auth_token: auth_token.trim().to_string(),
        workspace_root,
        allow_full_fs,
        allow_desktop,
    }
}

fn call_ls(
    settings: &Settings,
    service: &str,
    method: &str,
    csrf_header: &str,
    payload: Value,
) -> Result<Value, String> {
    if settings.ls_address.is_empty() || settings.csrf_token.is_empty() {
        return Err(
            "Missing ANTIGRAVITY_LS_ADDRESS or ANTIGRAVITY_CSRF_TOKEN. Start from an Antigravity shell or set env / config.json.".into()
        );
    }
    let url = format!("http://{}/{}/{}", settings.ls_address, service, method);
    let resp = ureq::post(&url)
        .timeout(Duration::from_secs(15))
        .set("Content-Type", "application/json")
        .set("Connect-Protocol-Version", "1")
        .set(csrf_header, &settings.csrf_token)
        .send_json(payload);

    match resp {
        Ok(r) => r
            .into_json::<Value>()
            .map_err(|e| format!("Invalid JSON response: {e}")),
        Err(ureq::Error::Status(code, r)) => {
            let body = r.into_string().unwrap_or_default();
            Err(format!("{service}/{method} HTTP {code}: {body}"))
        }
        Err(ureq::Error::Transport(e)) => Err(format!(
            "Failed to reach Antigravity at {}: {e}",
            settings.ls_address
        )),
    }
}

fn call_conversation_service(
    settings: &Settings,
    method: &str,
    payload: Value,
) -> Result<Value, String> {
    call_ls(
        settings,
        "product.v1.ConversationService",
        method,
        "x-antigravity-csrf-token",
        payload,
    )
}

fn valid_cid(cid: &str) -> bool {
    !cid.is_empty() && cid.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn brain_dir(cid: &str) -> Result<PathBuf, String> {
    if !valid_cid(cid) {
        return Err("Invalid conversationId format.".into());
    }
    Ok(home_dir()
        .join(".gemini")
        .join("antigravity")
        .join("brain")
        .join(cid))
}

fn list_artifact_paths(cid: &str, include_system: bool) -> Result<Vec<String>, String> {
    let root = brain_dir(cid)?;
    if !root.is_dir() {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let p = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if !include_system && name == ".system_generated" {
                continue;
            }
            if p.is_dir() {
                stack.push(p);
            } else if let Ok(rel) = p.strip_prefix(&root) {
                files.push(rel.to_string_lossy().replace('\\', "/"));
            }
            if files.len() >= 100 {
                break;
            }
        }
    }
    files.sort();
    Ok(files)
}

fn read_transcript_tail(cid: &str, last_n: usize) -> Result<Vec<Value>, String> {
    let path = brain_dir(cid)?
        .join(".system_generated")
        .join("logs")
        .join("transcript.jsonl");
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let raw = fs::read_to_string(path).map_err(|e| format!("Failed reading transcript: {e}"))?;
    let lines: Vec<&str> = raw.lines().filter(|l| !l.trim().is_empty()).collect();
    let keep = last_n.clamp(1, 50);
    let start = lines.len().saturating_sub(keep);
    let mut out = Vec::new();
    for line in &lines[start..] {
        if let Ok(item) = serde_json::from_str::<Value>(line) {
            let content: String = item
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or("")
                .chars()
                .take(4000)
                .collect();
            out.push(json!({
                "step": item.get("step_index").cloned().unwrap_or(Value::Null),
                "source": item.get("source").cloned().unwrap_or(Value::Null),
                "type": item.get("type").cloned().unwrap_or(Value::Null),
                "status": item.get("status").cloned().unwrap_or(Value::Null),
                "content": content,
                "toolCalls": item.get("tool_calls").cloned().unwrap_or(Value::Null),
            }));
        }
    }
    Ok(out)
}

fn list_disk_sessions(limit: usize) -> Value {
    let root = home_dir().join(".gemini").join("antigravity").join("brain");
    let mut sessions: Vec<(u64, Value)> = Vec::new();
    if let Ok(entries) = fs::read_dir(&root) {
        for entry in entries.flatten() {
            let p = entry.path();
            if !p.is_dir() {
                continue;
            }
            let cid = entry.file_name().to_string_lossy().to_string();
            if !valid_cid(&cid) {
                continue;
            }
            let sys = p.join(".system_generated");
            let transcript = sys.join("logs").join("transcript.jsonl");
            let tasks_dir = sys.join("tasks");
            let modified = fs::metadata(&transcript)
                .or_else(|_| fs::metadata(&p))
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let task_logs = fs::read_dir(&tasks_dir)
                .map(|rd| rd.flatten().count())
                .unwrap_or(0);
            sessions.push((
                modified,
                json!({
                    "conversationId": cid,
                    "hasTranscript": transcript.is_file(),
                    "taskLogCount": task_logs,
                    "modifiedUnix": modified,
                }),
            ));
        }
    }
    sessions.sort_by(|a, b| b.0.cmp(&a.0));
    let items: Vec<Value> = sessions.into_iter().take(limit.clamp(1, 100)).map(|(_, v)| v).collect();
    json!({"sessions": items})
}

fn list_task_logs(cid: &str) -> Result<Value, String> {
    let dir = brain_dir(cid)?.join(".system_generated").join("tasks");
    if !dir.is_dir() {
        return Ok(json!({"conversationId": cid, "logs": []}));
    }
    let mut logs = Vec::new();
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() {
                let bytes = fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
                logs.push(json!({
                    "name": entry.file_name().to_string_lossy(),
                    "bytes": bytes,
                }));
            }
        }
    }
    logs.sort_by(|a, b| {
        a.get("name").and_then(Value::as_str).cmp(&b.get("name").and_then(Value::as_str))
    });
    Ok(json!({"conversationId": cid, "logs": logs}))
}

fn read_task_log(cid: &str, log_name: &str, tail_lines: usize) -> Result<Value, String> {
    if log_name.is_empty()
        || log_name.contains('/')
        || log_name.contains('\\')
        || log_name.contains("..")
    {
        return Err("Invalid task log filename.".into());
    }
    let dir = fs::canonicalize(brain_dir(cid)?.join(".system_generated").join("tasks"))
        .map_err(|e| format!("Tasks dir missing: {e}"))?;
    let target = fs::canonicalize(dir.join(log_name))
        .map_err(|e| format!("Task log not found: {e}"))?;
    if !target.starts_with(&dir) {
        return Err("Access denied: path escapes tasks directory.".into());
    }
    let raw = fs::read_to_string(&target).map_err(|e| format!("Failed reading task log: {e}"))?;
    let lines: Vec<&str> = raw.lines().collect();
    let keep = tail_lines.clamp(1, 300);
    let start = lines.len().saturating_sub(keep);
    Ok(json!({
        "conversationId": cid,
        "logName": log_name,
        "totalLines": lines.len(),
        "content": lines[start..].join("\n"),
    }))
}

fn extract_last_model_reply(cid: &str) -> String {
    let Ok(items) = read_transcript_tail(cid, 25) else {
        return String::new();
    };
    for item in items.into_iter().rev() {
        let src = item.get("source").and_then(Value::as_str).unwrap_or("");
        let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
        let content = item.get("content").and_then(Value::as_str).unwrap_or("");
        if src == "MODEL" && kind == "PLANNER_RESPONSE" && !content.is_empty() {
            return content.to_string();
        }
    }
    String::new()
}

fn wait_for_idle(settings: &Settings, cid: &str, mut conv: Value, wait_sec: u64) -> Result<Value, String> {
    let deadline = Instant::now() + Duration::from_secs(wait_sec.min(300));
    while !cid.is_empty() && wait_sec > 0 && Instant::now() < deadline {
        if conv.pointer("/state/runState").and_then(Value::as_str) == Some("RUN_STATE_IDLE") {
            break;
        }
        thread::sleep(Duration::from_millis(1500));
        conv = call_conversation_service(
            settings,
            "GetConversation",
            json!({"conversationId": cid}),
        )?;
    }
    Ok(conv)
}

fn resolve_workspace_path(root: &Path, rel_or_abs: &str) -> Result<PathBuf, String> {
    let candidate = if rel_or_abs.trim().is_empty() {
        root.to_path_buf()
    } else {
        let p = PathBuf::from(rel_or_abs);
        if p.is_absolute() { p } else { root.join(p) }
    };
    let canonical = fs::canonicalize(&candidate)
        .map_err(|e| format!("Path not found ({}): {e}", candidate.display()))?;
    if !canonical.starts_with(root) {
        return Err(format!(
            "Access denied: path escapes workspace root ({})",
            root.display()
        ));
    }
    Ok(canonical)
}

fn resolve_fs_path(settings: &Settings, raw_path: &str, must_exist: bool) -> Result<PathBuf, String> {
    if raw_path.trim().is_empty() {
        return Err("Path must not be empty.".into());
    }
    let p = PathBuf::from(raw_path);
    let candidate = if p.is_absolute() { p } else { settings.workspace_root.join(p) };
    if settings.allow_full_fs {
        return if must_exist {
            fs::canonicalize(&candidate)
                .map_err(|e| format!("Path not found ({}): {e}", candidate.display()))
        } else {
            Ok(candidate)
        };
    }
    if must_exist {
        return resolve_workspace_path(&settings.workspace_root, raw_path);
    }
    if candidate.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return Err("Access denied: '..' is not allowed when restricted to workspace.".into());
    }
    let mut probe = candidate.as_path();
    while !probe.exists() {
        probe = probe
            .parent()
            .ok_or_else(|| "Access denied: no existing ancestor within workspace.".to_string())?;
    }
    let canon_ancestor = fs::canonicalize(probe).map_err(|e| format!("Invalid path: {e}"))?;
    if !canon_ancestor.starts_with(&settings.workspace_root) {
        return Err(format!(
            "Access denied: path escapes workspace root ({})",
            settings.workspace_root.display()
        ));
    }
    Ok(candidate)
}

#[cfg(windows)]
extern "system" {
    fn SetCursorPos(x: i32, y: i32) -> i32;
    fn mouse_event(dw_flags: u32, dx: u32, dy: u32, dw_data: u32, dw_extra_info: usize);
    fn GetSystemMetrics(n_index: i32) -> i32;
}

fn require_desktop(settings: &Settings) -> Result<(), String> {
    if !settings.allow_desktop {
        return Err("Desktop control is disabled. Pass --allow-desktop (or MCP_ALLOW_DESKTOP=1) to enable it.".into());
    }
    Ok(())
}

fn run_command_with_timeout(
    program: &str,
    args: &[&str],
    cwd: Option<&Path>,
    envs: &[(&str, &str)],
    timeout_sec: u64,
) -> Result<(i32, String, String, bool), String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().map_err(|e| format!("Failed spawning {program}: {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(timeout_sec.clamp(1, 120));
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    timed_out = true;
                    break;
                }
                thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(format!("Failed waiting on {program}: {e}")),
        }
    }
    let out = child.wait_with_output().map_err(|e| format!("Failed collecting output: {e}"))?;
    let cap = |b: Vec<u8>| -> String {
        String::from_utf8_lossy(&b).chars().take(16000).collect()
    };
    Ok((
        out.status.code().unwrap_or(-1),
        cap(out.stdout),
        cap(out.stderr),
        timed_out,
    ))
}

fn run_ps(script: &str, sta: bool, envs: &[(&str, &str)], timeout_sec: u64) -> Result<String, String> {
    let mut args = vec!["-NoProfile", "-NonInteractive"];
    if sta {
        args.push("-STA");
    }
    args.extend(["-Command", script]);
    let (code, stdout, stderr, timed_out) = run_command_with_timeout("powershell", &args, None, envs, timeout_sec)?;
    if timed_out {
        return Err("PowerShell operation timed out.".into());
    }
    if code != 0 {
        return Err(format!("PowerShell exited {code}: {}", stderr.trim()));
    }
    Ok(stdout)
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "antigravity_list_conversations",
            "description": "List recent local Antigravity conversations with IDs, titles, summaries, and run states.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pageSize": {"type": "integer", "minimum": 1, "maximum": 100, "default": 20},
                    "includeArchived": {"type": "boolean", "default": false},
                    "projectId": {"type": "string"}
                }
            }
        },
        {
            "name": "antigravity_get_conversation",
            "description": "Get metadata, title, summary, and runState for a specific Antigravity conversation.",
            "inputSchema": {
                "type": "object",
                "properties": {"conversationId": {"type": "string"}},
                "required": ["conversationId"]
            }
        },
        {
            "name": "antigravity_send_task",
            "description": "Create a new Antigravity conversation and submit a prompt. Optionally wait until idle and return reply + artifacts.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "prompt": {"type": "string"},
                    "title": {"type": "string"},
                    "model": {"type": "string", "enum": ["flash_lite", "flash", "pro"], "default": "flash"},
                    "tags": {"type": "array", "items": {"type": "string"}},
                    "projectId": {"type": "string"},
                    "environmentId": {"type": "string"},
                    "waitSeconds": {"type": "integer", "minimum": 0, "maximum": 300, "default": 30}
                },
                "required": ["prompt"]
            }
        },
        {
            "name": "antigravity_wait_conversation",
            "description": "Poll an existing Antigravity conversation until RUN_STATE_IDLE (or timeout) and return its summary, reply, and artifacts.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "conversationId": {"type": "string"},
                    "waitSeconds": {"type": "integer", "minimum": 1, "maximum": 300, "default": 60}
                },
                "required": ["conversationId"]
            }
        },
        {
            "name": "antigravity_read_transcript",
            "description": "Read the latest steps, tool calls, and responses from an Antigravity conversation transcript.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "conversationId": {"type": "string"},
                    "lastN": {"type": "integer", "minimum": 1, "maximum": 50, "default": 10}
                },
                "required": ["conversationId"]
            }
        },
        {
            "name": "antigravity_update_conversation",
            "description": "Update title, pinned, starred, archived, or tags on an Antigravity conversation.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "conversationId": {"type": "string"},
                    "title": {"type": "string"},
                    "pinned": {"type": "boolean"},
                    "starred": {"type": "boolean"},
                    "archived": {"type": "boolean"},
                    "tags": {"type": "array", "items": {"type": "string"}}
                },
                "required": ["conversationId"]
            }
        },
        {
            "name": "antigravity_delete_conversation",
            "description": "Permanently delete an Antigravity conversation (requires confirm=true).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "conversationId": {"type": "string"},
                    "confirm": {"type": "boolean"}
                },
                "required": ["conversationId", "confirm"]
            }
        },
        {
            "name": "antigravity_list_artifacts",
            "description": "List artifacts and scratch files produced by an Antigravity conversation.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "conversationId": {"type": "string"},
                    "includeSystem": {"type": "boolean", "default": false}
                },
                "required": ["conversationId"]
            }
        },
        {
            "name": "antigravity_read_artifact",
            "description": "Read a text artifact or scratch file from an Antigravity conversation brain directory.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "conversationId": {"type": "string"},
                    "relativePath": {"type": "string"},
                    "startLine": {"type": "integer", "minimum": 1, "default": 1},
                    "endLine": {"type": "integer", "minimum": 1, "default": 200}
                },
                "required": ["conversationId", "relativePath"]
            }
        },
        {
            "name": "antigravity_list_plugins",
            "description": "List installed Antigravity plugins, their enabled state, skills, and rule counts.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "antigravity_list_sessions",
            "description": "List Antigravity sessions stored on local disk (~/.gemini/antigravity/brain), newest first, including archived/offline sessions.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "limit": {"type": "integer", "minimum": 1, "maximum": 100, "default": 30}
                }
            }
        },
        {
            "name": "antigravity_list_task_logs",
            "description": "List background task log files for an Antigravity session.",
            "inputSchema": {
                "type": "object",
                "properties": {"conversationId": {"type": "string"}},
                "required": ["conversationId"]
            }
        },
        {
            "name": "antigravity_read_task_log",
            "description": "Read the tail lines of a background task log file for an Antigravity session.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "conversationId": {"type": "string"},
                    "logName": {"type": "string"},
                    "tailLines": {"type": "integer", "minimum": 1, "maximum": 300, "default": 80}
                },
                "required": ["conversationId", "logName"]
            }
        },
        {
            "name": "workspace_read_file",
            "description": "Read a line slice from a file inside the configured workspace root.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "startLine": {"type": "integer", "minimum": 1, "default": 1},
                    "endLine": {"type": "integer", "minimum": 1, "default": 200}
                },
                "required": ["path"]
            }
        },
        {
            "name": "workspace_search",
            "description": "Search for a text pattern inside files under the configured workspace root.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {"type": "string"},
                    "path": {"type": "string", "default": ""},
                    "maxMatches": {"type": "integer", "minimum": 1, "maximum": 100, "default": 30}
                },
                "required": ["query"]
            }
        },
        {
            "name": "workspace_git_status",
            "description": "Run read-only git status --short and git diff --stat in the configured workspace root.",
            "inputSchema": {
                "type": "object",
                "properties": {"path": {"type": "string", "default": ""}}
            }
        },
        {
            "name": "fs_list_dir",
            "description": "List files and subdirectories in a path (full filesystem in stdio mode unless --workspace is set, or pass --allow-full-fs).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "recursive": {"type": "boolean", "default": false},
                    "maxEntries": {"type": "integer", "minimum": 1, "maximum": 500, "default": 200}
                },
                "required": ["path"]
            }
        },
        {
            "name": "fs_stat",
            "description": "Inspect file or directory metadata (exists, isFile, isDir, bytes, modifiedUnix).",
            "inputSchema": {
                "type": "object",
                "properties": {"path": {"type": "string"}},
                "required": ["path"]
            }
        },
        {
            "name": "fs_read_file",
            "description": "Read a file (with optional startLine/endLine) using full file access or configured workspace.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "startLine": {"type": "integer", "minimum": 1, "default": 1},
                    "endLine": {"type": "integer", "minimum": 1, "default": 400}
                },
                "required": ["path"]
            }
        },
        {
            "name": "fs_write_file",
            "description": "Create, overwrite, or append a file on disk.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "content": {"type": "string"},
                    "append": {"type": "boolean", "default": false},
                    "createDirs": {"type": "boolean", "default": true}
                },
                "required": ["path", "content"]
            }
        },
        {
            "name": "fs_edit_file",
            "description": "Replace an exact substring target with replacement inside a file.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "target": {"type": "string"},
                    "replacement": {"type": "string"}
                },
                "required": ["path", "target", "replacement"]
            }
        },
        {
            "name": "fs_move_path",
            "description": "Move or rename a file or directory.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "from": {"type": "string"},
                    "to": {"type": "string"}
                },
                "required": ["from", "to"]
            }
        },
        {
            "name": "fs_delete_path",
            "description": "Delete a file or directory (requires confirm=true).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "recursive": {"type": "boolean", "default": false},
                    "confirm": {"type": "boolean"}
                },
                "required": ["path", "confirm"]
            }
        },
        {
            "name": "desktop_run_command",
            "description": "Run a shell command (powershell or cmd) on the Windows desktop (disabled in HTTP mode unless --allow-desktop).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "command": {"type": "string"},
                    "shell": {"type": "string", "enum": ["powershell", "cmd"], "default": "powershell"},
                    "cwd": {"type": "string"},
                    "timeoutSeconds": {"type": "integer", "minimum": 1, "maximum": 120, "default": 30}
                },
                "required": ["command"]
            }
        },
        {
            "name": "desktop_list_processes",
            "description": "List running desktop processes with PID, name, window title, and memory MB.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "filter": {"type": "string"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 200, "default": 40}
                }
            }
        },
        {
            "name": "desktop_kill_process",
            "description": "Terminate a process by pid or name (requires confirm=true).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pid": {"type": "integer"},
                    "name": {"type": "string"},
                    "confirm": {"type": "boolean"}
                },
                "required": ["confirm"]
            }
        },
        {
            "name": "desktop_list_windows",
            "description": "List open desktop windows with PID, process name, and window title.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "desktop_focus_window",
            "description": "Restore and bring a desktop window to the foreground by pid or partial title.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pid": {"type": "integer"},
                    "title": {"type": "string"}
                }
            }
        },
        {
            "name": "desktop_screenshot",
            "description": "Capture the desktop screen to a PNG file and optionally return base64.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "includeBase64": {"type": "boolean", "default": false}
                }
            }
        },
        {
            "name": "desktop_mouse",
            "description": "Move, click, double-click, or scroll the desktop mouse cursor at (x, y).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["move", "left_click", "right_click", "middle_click", "double_click", "scroll"]},
                    "x": {"type": "integer"},
                    "y": {"type": "integer"},
                    "delta": {"type": "integer", "default": -120}
                },
                "required": ["action"]
            }
        },
        {
            "name": "desktop_keyboard",
            "description": "Send keystrokes or text to the active desktop window (uses SendKeys syntax like ^c, %{TAB}, {ENTER}).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "keys": {"type": "string"}
                },
                "required": ["keys"]
            }
        },
        {
            "name": "desktop_clipboard",
            "description": "Read or write the Windows clipboard text.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["get", "set"]},
                    "text": {"type": "string"}
                },
                "required": ["action"]
            }
        }
    ])
}

fn slice_lines(raw: &str, start_line: usize, end_line: usize) -> Value {
    let lines: Vec<&str> = raw.lines().collect();
    let total = lines.len();
    let s = start_line.max(1).min(total.max(1));
    let e = end_line.max(s).min(total);
    let snippet = if total == 0 {
        String::new()
    } else {
        lines[s - 1..e]
            .iter()
            .enumerate()
            .map(|(idx, l)| format!("{}: {}", s + idx, l))
            .collect::<Vec<_>>()
            .join("\n")
    };
    json!({"totalLines": total, "startLine": s, "endLine": e, "content": snippet})
}

fn list_plugins_summary(settings: &Settings) -> Result<Value, String> {
    let res = call_ls(
        settings,
        "exa.language_server_pb.LanguageServerService",
        "GetAllPlugins",
        "x-codeium-csrf-token",
        json!({}),
    )?;
    let plugins: Vec<Value> = res
        .get("plugins")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|p| {
                    let skills: Vec<&str> = p
                        .get("skills")
                        .and_then(Value::as_array)
                        .map(|s| s.iter().filter_map(|x| x.get("name").and_then(Value::as_str)).collect())
                        .unwrap_or_default();
                    let rules_count = p.get("rules").and_then(Value::as_array).map(|r| r.len()).unwrap_or(0);
                    json!({
                        "name": p.get("name").cloned().unwrap_or(Value::Null),
                        "disabled": p.get("disabled").and_then(Value::as_bool).unwrap_or(false),
                        "isGlobal": p.get("isGlobal").and_then(Value::as_bool).unwrap_or(false),
                        "skills": skills,
                        "rulesCount": rules_count,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(json!({"plugins": plugins}))
}

fn run_tool(name: &str, args: &Value, settings: &Settings) -> Result<Value, String> {
    match name {
        "antigravity_list_conversations" => {
            let mut payload = json!({
                "pageSize": args.get("pageSize").and_then(Value::as_u64).unwrap_or(20).clamp(1, 100),
                "includeArchived": args.get("includeArchived").and_then(Value::as_bool).unwrap_or(false),
            });
            if let Some(pid) = args.get("projectId").and_then(Value::as_str) {
                payload["projectId"] = json!(pid);
            }
            let res = call_conversation_service(settings, "ListConversations", payload)?;
            let items: Vec<Value> = res
                .get("conversations")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .map(|c| {
                            json!({
                                "id": c.get("id").cloned().unwrap_or(Value::Null),
                                "title": c.pointer("/annotations/title").cloned().unwrap_or(json!("")),
                                "summary": c.pointer("/state/summary").cloned().unwrap_or(json!("")),
                                "runState": c.pointer("/state/runState").cloned().unwrap_or(json!("")),
                                "updateTime": c.pointer("/state/updateTime").cloned().unwrap_or(json!("")),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            Ok(json!({
                "conversations": items,
                "nextPageToken": res.get("nextPageToken").cloned().unwrap_or(json!("")),
            }))
        }
        "antigravity_get_conversation" => {
            let cid = args.get("conversationId").and_then(Value::as_str).ok_or("Missing conversationId")?;
            call_conversation_service(settings, "GetConversation", json!({"conversationId": cid}))
        }
        "antigravity_send_task" => {
            let prompt = args.get("prompt").and_then(Value::as_str).ok_or("Missing prompt")?;
            let model = args.get("model").and_then(Value::as_str).unwrap_or("flash");
            let mut payload = json!({
                "model": model,
                "prompt": [{"text": prompt}],
            });
            for k in ["title", "tags", "projectId", "environmentId"] {
                if let Some(v) = args.get(k) {
                    if !v.is_null() {
                        payload[k] = v.clone();
                    }
                }
            }
            let created = call_conversation_service(settings, "CreateConversation", payload)?;
            let conv = created.get("conversation").cloned().unwrap_or(json!({}));
            let cid = conv.get("id").and_then(Value::as_str).unwrap_or("").to_string();
            let wait_sec = args.get("waitSeconds").and_then(Value::as_u64).unwrap_or(30);
            let final_conv = wait_for_idle(settings, &cid, conv, wait_sec)?;
            let reply = if cid.is_empty() { String::new() } else { extract_last_model_reply(&cid) };
            let artifacts = if cid.is_empty() { Vec::new() } else { list_artifact_paths(&cid, false).unwrap_or_default() };
            Ok(json!({
                "conversationId": cid,
                "runState": final_conv.pointer("/state/runState").cloned().unwrap_or(Value::Null),
                "summary": final_conv.pointer("/state/summary").cloned().unwrap_or(Value::Null),
                "reply": reply,
                "artifacts": artifacts,
            }))
        }
        "antigravity_wait_conversation" => {
            let cid = args.get("conversationId").and_then(Value::as_str).ok_or("Missing conversationId")?;
            let wait_sec = args.get("waitSeconds").and_then(Value::as_u64).unwrap_or(60).max(1);
            let conv = call_conversation_service(settings, "GetConversation", json!({"conversationId": cid}))?;
            let final_conv = wait_for_idle(settings, cid, conv, wait_sec)?;
            Ok(json!({
                "conversationId": cid,
                "runState": final_conv.pointer("/state/runState").cloned().unwrap_or(Value::Null),
                "summary": final_conv.pointer("/state/summary").cloned().unwrap_or(Value::Null),
                "reply": extract_last_model_reply(cid),
                "artifacts": list_artifact_paths(cid, false).unwrap_or_default(),
            }))
        }
        "antigravity_read_transcript" => {
            let cid = args.get("conversationId").and_then(Value::as_str).ok_or("Missing conversationId")?;
            let last_n = args.get("lastN").and_then(Value::as_u64).unwrap_or(10) as usize;
            Ok(json!({"conversationId": cid, "entries": read_transcript_tail(cid, last_n)?}))
        }
        "antigravity_update_conversation" => {
            let cid = args.get("conversationId").and_then(Value::as_str).ok_or("Missing conversationId")?;
            let mut ann = serde_json::Map::new();
            for k in ["title", "pinned", "starred", "archived", "tags"] {
                if let Some(v) = args.get(k) {
                    ann.insert(k.to_string(), v.clone());
                }
            }
            call_conversation_service(settings, "UpdateConversation", json!({"conversationId": cid, "annotations": ann}))
        }
        "antigravity_delete_conversation" => {
            let cid = args.get("conversationId").and_then(Value::as_str).ok_or("Missing conversationId")?;
            if args.get("confirm").and_then(Value::as_bool) != Some(true) {
                return Err("Set confirm=true to delete a conversation.".into());
            }
            call_conversation_service(settings, "DeleteConversation", json!({"conversationId": cid}))?;
            Ok(json!({"deleted": cid}))
        }
        "antigravity_list_artifacts" => {
            let cid = args.get("conversationId").and_then(Value::as_str).ok_or("Missing conversationId")?;
            let include_sys = args.get("includeSystem").and_then(Value::as_bool).unwrap_or(false);
            Ok(json!({"conversationId": cid, "files": list_artifact_paths(cid, include_sys)?}))
        }
        "antigravity_read_artifact" => {
            let cid = args.get("conversationId").and_then(Value::as_str).ok_or("Missing conversationId")?;
            let rel = args.get("relativePath").and_then(Value::as_str).ok_or("Missing relativePath")?;
            let root = fs::canonicalize(brain_dir(cid)?).map_err(|e| format!("Conversation dir missing: {e}"))?;
            let target = fs::canonicalize(root.join(rel)).map_err(|e| format!("Artifact not found: {e}"))?;
            if !target.starts_with(&root) {
                return Err("Access denied: path escapes conversation brain directory.".into());
            }
            let raw = fs::read_to_string(&target).map_err(|e| format!("Failed reading file: {e}"))?;
            let s = args.get("startLine").and_then(Value::as_u64).unwrap_or(1) as usize;
            let e = args.get("endLine").and_then(Value::as_u64).unwrap_or(200) as usize;
            Ok(slice_lines(&raw, s, e))
        }
        "antigravity_list_plugins" => list_plugins_summary(settings),
        "antigravity_list_sessions" => {
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(30) as usize;
            Ok(list_disk_sessions(limit))
        }
        "antigravity_list_task_logs" => {
            let cid = args.get("conversationId").and_then(Value::as_str).ok_or("Missing conversationId")?;
            list_task_logs(cid)
        }
        "antigravity_read_task_log" => {
            let cid = args.get("conversationId").and_then(Value::as_str).ok_or("Missing conversationId")?;
            let log_name = args.get("logName").and_then(Value::as_str).ok_or("Missing logName")?;
            let tail = args.get("tailLines").and_then(Value::as_u64).unwrap_or(80) as usize;
            read_task_log(cid, log_name, tail)
        }
        "workspace_read_file" => {
            let p = args.get("path").and_then(Value::as_str).ok_or("Missing path")?;
            let target = resolve_workspace_path(&settings.workspace_root, p)?;
            let raw = fs::read_to_string(&target).map_err(|e| format!("Failed reading file: {e}"))?;
            let s = args.get("startLine").and_then(Value::as_u64).unwrap_or(1) as usize;
            let e = args.get("endLine").and_then(Value::as_u64).unwrap_or(200) as usize;
            let mut res = slice_lines(&raw, s, e);
            res["path"] = json!(target.to_string_lossy());
            Ok(res)
        }
        "workspace_search" => {
            let query = args.get("query").and_then(Value::as_str).ok_or("Missing query")?;
            if query.is_empty() {
                return Err("Query must not be empty.".into());
            }
            let rel = args.get("path").and_then(Value::as_str).unwrap_or("");
            let start = resolve_workspace_path(&settings.workspace_root, rel)?;
            let max_matches = args.get("maxMatches").and_then(Value::as_u64).unwrap_or(30).clamp(1, 100) as usize;
            let mut matches = Vec::new();
            let mut stack = vec![start];
            while let Some(cur) = stack.pop() {
                if matches.len() >= max_matches {
                    break;
                }
                if cur.is_dir() {
                    let Ok(entries) = fs::read_dir(&cur) else { continue };
                    for entry in entries.flatten() {
                        let name = entry.file_name().to_string_lossy().to_string();
                        if matches!(name.as_str(), ".git" | "target" | "node_modules" | "__pycache__") {
                            continue;
                        }
                        stack.push(entry.path());
                    }
                } else if cur.is_file() {
                    if let Ok(meta) = cur.metadata() {
                        if meta.len() > 1_000_000 {
                            continue;
                        }
                    }
                    let Ok(text) = fs::read_to_string(&cur) else { continue };
                    for (idx, line) in text.lines().enumerate() {
                        if line.contains(query) {
                            let rel_path = cur
                                .strip_prefix(&settings.workspace_root)
                                .unwrap_or(&cur)
                                .to_string_lossy()
                                .replace('\\', "/");
                            matches.push(json!({"file": rel_path, "line": idx + 1, "text": line.chars().take(240).collect::<String>()}));
                            if matches.len() >= max_matches {
                                break;
                            }
                        }
                    }
                }
            }
            Ok(json!({"root": settings.workspace_root.to_string_lossy(), "matches": matches}))
        }
        "workspace_git_status" => {
            let rel = args.get("path").and_then(Value::as_str).unwrap_or("");
            let target = resolve_workspace_path(&settings.workspace_root, rel)?;
            let status_out = Command::new("git")
                .args(["status", "--short"])
                .current_dir(&target)
                .output()
                .map_err(|e| format!("Failed running git: {e}"))?;
            let diff_out = Command::new("git")
                .args(["diff", "--stat"])
                .current_dir(&target)
                .output()
                .map_err(|e| format!("Failed running git diff: {e}"))?;
            Ok(json!({
                "cwd": target.to_string_lossy(),
                "status": String::from_utf8_lossy(&status_out.stdout),
                "diffStat": String::from_utf8_lossy(&diff_out.stdout),
                "stderr": String::from_utf8_lossy(&status_out.stderr),
            }))
        }
        "fs_list_dir" => {
            let raw_path = args.get("path").and_then(Value::as_str).ok_or("Missing path")?;
            let root = resolve_fs_path(settings, raw_path, true)?;
            let recursive = args.get("recursive").and_then(Value::as_bool).unwrap_or(false);
            let max_entries = args.get("maxEntries").and_then(Value::as_u64).unwrap_or(200).clamp(1, 500) as usize;
            let mut items = Vec::new();
            let mut stack = vec![root.clone()];
            while let Some(dir) = stack.pop() {
                if items.len() >= max_entries {
                    break;
                }
                let Ok(entries) = fs::read_dir(&dir) else { continue };
                for entry in entries.flatten() {
                    let p = entry.path();
                    let is_dir = p.is_dir();
                    let bytes = if is_dir { 0 } else { fs::metadata(&p).map(|m| m.len()).unwrap_or(0) };
                    let rel = p.strip_prefix(&root).unwrap_or(&p).to_string_lossy().replace('\\', "/");
                    items.push(json!({"name": rel, "isDir": is_dir, "bytes": bytes}));
                    if recursive && is_dir {
                        stack.push(p);
                    }
                    if items.len() >= max_entries {
                        break;
                    }
                }
            }
            Ok(json!({"path": root.to_string_lossy(), "entries": items}))
        }
        "fs_stat" => {
            let raw_path = args.get("path").and_then(Value::as_str).ok_or("Missing path")?;
            let target = resolve_fs_path(settings, raw_path, false)?;
            match fs::metadata(&target) {
                Ok(m) => {
                    let modified = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
                    Ok(json!({"path": target.to_string_lossy(), "exists": true, "isFile": m.is_file(), "isDir": m.is_dir(), "bytes": m.len(), "modifiedUnix": modified}))
                }
                Err(_) => Ok(json!({"path": target.to_string_lossy(), "exists": false})),
            }
        }
        "fs_read_file" => {
            let raw_path = args.get("path").and_then(Value::as_str).ok_or("Missing path")?;
            let target = resolve_fs_path(settings, raw_path, true)?;
            let raw = fs::read_to_string(&target).map_err(|e| format!("Failed reading file: {e}"))?;
            let s = args.get("startLine").and_then(Value::as_u64).unwrap_or(1) as usize;
            let e = args.get("endLine").and_then(Value::as_u64).unwrap_or(400) as usize;
            let mut res = slice_lines(&raw, s, e);
            res["path"] = json!(target.to_string_lossy());
            Ok(res)
        }
        "fs_write_file" => {
            let raw_path = args.get("path").and_then(Value::as_str).ok_or("Missing path")?;
            let content = args.get("content").and_then(Value::as_str).ok_or("Missing content")?;
            let append = args.get("append").and_then(Value::as_bool).unwrap_or(false);
            let create_dirs = args.get("createDirs").and_then(Value::as_bool).unwrap_or(true);
            let target = resolve_fs_path(settings, raw_path, false)?;
            if create_dirs {
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent).map_err(|e| format!("Failed creating parent dirs: {e}"))?;
                }
            }
            if append {
                let mut f = fs::OpenOptions::new().create(true).append(true).open(&target).map_err(|e| format!("Failed opening file: {e}"))?;
                f.write_all(content.as_bytes()).map_err(|e| format!("Failed appending file: {e}"))?;
            } else {
                fs::write(&target, content).map_err(|e| format!("Failed writing file: {e}"))?;
            }
            Ok(json!({"path": target.to_string_lossy(), "bytesWritten": content.len(), "append": append}))
        }
        "fs_edit_file" => {
            let raw_path = args.get("path").and_then(Value::as_str).ok_or("Missing path")?;
            let target_str = args.get("target").and_then(Value::as_str).ok_or("Missing target")?;
            let replacement = args.get("replacement").and_then(Value::as_str).ok_or("Missing replacement")?;
            if target_str.is_empty() {
                return Err("target must not be empty.".into());
            }
            let target = resolve_fs_path(settings, raw_path, true)?;
            let raw = fs::read_to_string(&target).map_err(|e| format!("Failed reading file: {e}"))?;
            let count = raw.matches(target_str).count();
            if count == 0 {
                return Err("Target substring not found in file.".into());
            }
            let updated = raw.replace(target_str, replacement);
            fs::write(&target, updated).map_err(|e| format!("Failed writing edited file: {e}"))?;
            Ok(json!({"path": target.to_string_lossy(), "replacements": count}))
        }
        "fs_move_path" => {
            let from_raw = args.get("from").and_then(Value::as_str).ok_or("Missing from")?;
            let to_raw = args.get("to").and_then(Value::as_str).ok_or("Missing to")?;
            let from = resolve_fs_path(settings, from_raw, true)?;
            let to = resolve_fs_path(settings, to_raw, false)?;
            if let Some(parent) = to.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("Failed creating destination parent: {e}"))?;
            }
            fs::rename(&from, &to).map_err(|e| format!("Failed moving path: {e}"))?;
            Ok(json!({"from": from.to_string_lossy(), "to": to.to_string_lossy()}))
        }
        "fs_delete_path" => {
            let raw_path = args.get("path").and_then(Value::as_str).ok_or("Missing path")?;
            if args.get("confirm").and_then(Value::as_bool) != Some(true) {
                return Err("Set confirm=true to delete a path.".into());
            }
            let recursive = args.get("recursive").and_then(Value::as_bool).unwrap_or(false);
            let target = resolve_fs_path(settings, raw_path, true)?;
            if target.is_dir() {
                if recursive {
                    fs::remove_dir_all(&target).map_err(|e| format!("Failed deleting dir: {e}"))?;
                } else {
                    fs::remove_dir(&target).map_err(|e| format!("Failed deleting empty dir: {e}"))?;
                }
            } else {
                fs::remove_file(&target).map_err(|e| format!("Failed deleting file: {e}"))?;
            }
            Ok(json!({"deleted": target.to_string_lossy()}))
        }
        "desktop_run_command" => {
            require_desktop(settings)?;
            let command = args.get("command").and_then(Value::as_str).ok_or("Missing command")?;
            let shell = args.get("shell").and_then(Value::as_str).unwrap_or("powershell");
            let timeout_sec = args.get("timeoutSeconds").and_then(Value::as_u64).unwrap_or(30);
            let cwd_buf = match args.get("cwd").and_then(Value::as_str) {
                Some(c) if !c.trim().is_empty() => Some(resolve_fs_path(settings, c, true)?),
                _ => None,
            };
            let (prog, prog_args): (&str, Vec<&str>) = if shell == "cmd" {
                ("cmd", vec!["/C", command])
            } else {
                ("powershell", vec!["-NoProfile", "-NonInteractive", "-Command", command])
            };
            let (code, stdout, stderr, timed_out) =
                run_command_with_timeout(prog, &prog_args, cwd_buf.as_deref(), &[], timeout_sec)?;
            Ok(json!({
                "exitCode": code,
                "timedOut": timed_out,
                "stdout": stdout,
                "stderr": stderr,
            }))
        }
        "desktop_list_processes" => {
            require_desktop(settings)?;
            let filter = args.get("filter").and_then(Value::as_str).unwrap_or("");
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(40).clamp(1, 200);
            let script = r#"
$f = $env:AG_PROC_FILTER
$lim = [int]$env:AG_PROC_LIMIT
$list = Get-Process | Where-Object { -not $f -or $_.ProcessName -like "*$f*" } | Sort-Object WorkingSet64 -Descending | Select-Object -First $lim | ForEach-Object {
  [PSCustomObject]@{ pid = $_.Id; name = $_.ProcessName; title = $_.MainWindowTitle; memoryMB = [math]::Round($_.WorkingSet64 / 1MB, 1) }
}
@($list) | ConvertTo-Json -Compress
"#;
            let limit_s = limit.to_string();
            let out = run_ps(script, false, &[("AG_PROC_FILTER", filter), ("AG_PROC_LIMIT", &limit_s)], 15)?;
            let parsed: Value = serde_json::from_str(out.trim()).unwrap_or(json!([]));
            Ok(json!({"processes": parsed}))
        }
        "desktop_kill_process" => {
            require_desktop(settings)?;
            if args.get("confirm").and_then(Value::as_bool) != Some(true) {
                return Err("Set confirm=true to kill a process.".into());
            }
            let pid_s = args.get("pid").and_then(Value::as_u64).map(|v| v.to_string()).unwrap_or_default();
            let name = args.get("name").and_then(Value::as_str).unwrap_or("");
            if pid_s.is_empty() && name.is_empty() {
                return Err("Provide either pid or name.".into());
            }
            let script = r#"
if ($env:AG_KILL_PID) { Stop-Process -Id ([int]$env:AG_KILL_PID) -Force -ErrorAction Stop }
else { Stop-Process -Name $env:AG_KILL_NAME -Force -ErrorAction Stop }
'ok'
"#;
            run_ps(script, false, &[("AG_KILL_PID", &pid_s), ("AG_KILL_NAME", name)], 15)?;
            Ok(json!({"killed": if !pid_s.is_empty() { json!(pid_s) } else { json!(name) }}))
        }
        "desktop_list_windows" => {
            require_desktop(settings)?;
            let script = r#"
$wins = Get-Process | Where-Object { $_.MainWindowHandle -ne 0 -and $_.MainWindowTitle } | Select-Object @{n='pid';e={$_.Id}}, @{n='name';e={$_.ProcessName}}, @{n='title';e={$_.MainWindowTitle}}
@($wins) | ConvertTo-Json -Compress
"#;
            let out = run_ps(script, false, &[], 15)?;
            let parsed: Value = serde_json::from_str(out.trim()).unwrap_or(json!([]));
            Ok(json!({"windows": parsed}))
        }
        "desktop_focus_window" => {
            require_desktop(settings)?;
            let pid_s = args.get("pid").and_then(Value::as_u64).map(|v| v.to_string()).unwrap_or_default();
            let title = args.get("title").and_then(Value::as_str).unwrap_or("");
            if pid_s.is_empty() && title.is_empty() {
                return Err("Provide either pid or title.".into());
            }
            let script = r#"
Add-Type -TypeDefinition 'using System; using System.Runtime.InteropServices; public class Win32Focus { [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd); [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow); }'
$p = if ($env:AG_WIN_PID) { Get-Process -Id ([int]$env:AG_WIN_PID) -ErrorAction Stop } else { Get-Process | Where-Object { $_.MainWindowHandle -ne 0 -and $_.MainWindowTitle -like "*$($env:AG_WIN_TITLE)*" } | Select-Object -First 1 }
if (-not $p -or $p.MainWindowHandle -eq 0) { throw "Window not found" }
[Win32Focus]::ShowWindow($p.MainWindowHandle, 9) | Out-Null
[Win32Focus]::SetForegroundWindow($p.MainWindowHandle) | Out-Null
[PSCustomObject]@{ pid = $p.Id; name = $p.ProcessName; title = $p.MainWindowTitle } | ConvertTo-Json -Compress
"#;
            let out = run_ps(script, false, &[("AG_WIN_PID", &pid_s), ("AG_WIN_TITLE", title)], 15)?;
            let parsed: Value = serde_json::from_str(out.trim()).unwrap_or(json!({}));
            Ok(parsed)
        }
        "desktop_screenshot" => {
            require_desktop(settings)?;
            let include_b64 = args.get("includeBase64").and_then(Value::as_bool).unwrap_or(false);
            let default_path = env::temp_dir().join("antigravity_desktop.png");
            let out_path = match args.get("path").and_then(Value::as_str) {
                Some(p) if !p.trim().is_empty() => resolve_fs_path(settings, p, false)?,
                _ => default_path,
            };
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("Failed creating screenshot dir: {e}"))?;
            }
            let out_str = out_path.to_string_lossy().to_string();
            let b64_flag = if include_b64 { "1" } else { "0" };
            let script = r#"
Add-Type -AssemblyName System.Windows.Forms,System.Drawing
$bounds = [System.Windows.Forms.SystemInformation]::VirtualScreen
$bmp = New-Object System.Drawing.Bitmap $bounds.Width, $bounds.Height
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($bounds.Location, [System.Drawing.Point]::Empty, $bounds.Size)
$bmp.Save($env:AG_SHOT_PATH, [System.Drawing.Imaging.ImageFormat]::Png)
$g.Dispose(); $bmp.Dispose()
$b64 = if ($env:AG_SHOT_B64 -eq '1') { [Convert]::ToBase64String([IO.File]::ReadAllBytes($env:AG_SHOT_PATH)) } else { '' }
[PSCustomObject]@{ path = $env:AG_SHOT_PATH; width = $bounds.Width; height = $bounds.Height; base64 = $b64 } | ConvertTo-Json -Compress
"#;
            let out = run_ps(script, true, &[("AG_SHOT_PATH", &out_str), ("AG_SHOT_B64", b64_flag)], 20)?;
            let parsed: Value = serde_json::from_str(out.trim()).unwrap_or(json!({"path": out_str}));
            Ok(parsed)
        }
        "desktop_mouse" => {
            require_desktop(settings)?;
            #[cfg(windows)]
            {
                let action = args.get("action").and_then(Value::as_str).ok_or("Missing action")?;
                if let (Some(x), Some(y)) = (args.get("x").and_then(Value::as_i64), args.get("y").and_then(Value::as_i64)) {
                    unsafe { SetCursorPos(x as i32, y as i32) };
                }
                unsafe {
                    match action {
                        "move" => {}
                        "left_click" => {
                            mouse_event(0x0002, 0, 0, 0, 0);
                            mouse_event(0x0004, 0, 0, 0, 0);
                        }
                        "right_click" => {
                            mouse_event(0x0008, 0, 0, 0, 0);
                            mouse_event(0x0010, 0, 0, 0, 0);
                        }
                        "middle_click" => {
                            mouse_event(0x0020, 0, 0, 0, 0);
                            mouse_event(0x0040, 0, 0, 0, 0);
                        }
                        "double_click" => {
                            mouse_event(0x0002, 0, 0, 0, 0);
                            mouse_event(0x0004, 0, 0, 0, 0);
                            thread::sleep(Duration::from_millis(40));
                            mouse_event(0x0002, 0, 0, 0, 0);
                            mouse_event(0x0004, 0, 0, 0, 0);
                        }
                        "scroll" => {
                            let delta = args.get("delta").and_then(Value::as_i64).unwrap_or(-120) as i32;
                            mouse_event(0x0800, 0, 0, delta as u32, 0);
                        }
                        _ => return Err(format!("Unsupported mouse action: {action}")),
                    }
                }
                let (sw, sh) = unsafe { (GetSystemMetrics(0), GetSystemMetrics(1)) };
                Ok(json!({"action": action, "screenWidth": sw, "screenHeight": sh}))
            }
            #[cfg(not(windows))]
            {
                Err("desktop_mouse is only supported on Windows.".into())
            }
        }
        "desktop_keyboard" => {
            require_desktop(settings)?;
            let keys = args.get("keys").and_then(Value::as_str).ok_or("Missing keys")?;
            let script = r#"
Add-Type -AssemblyName System.Windows.Forms
[System.Windows.Forms.SendKeys]::SendWait($env:AG_SEND_KEYS)
'ok'
"#;
            run_ps(script, true, &[("AG_SEND_KEYS", keys)], 15)?;
            Ok(json!({"sent": true}))
        }
        "desktop_clipboard" => {
            require_desktop(settings)?;
            let action = args.get("action").and_then(Value::as_str).ok_or("Missing action")?;
            match action {
                "get" => {
                    let out = run_ps("Get-Clipboard -Raw", true, &[], 10)?;
                    Ok(json!({"text": out}))
                }
                "set" => {
                    let text = args.get("text").and_then(Value::as_str).ok_or("Missing text")?;
                    run_ps("Set-Clipboard -Value $env:AG_CLIP_TEXT", true, &[("AG_CLIP_TEXT", text)], 10)?;
                    Ok(json!({"copiedChars": text.len()}))
                }
                _ => Err(format!("Unsupported clipboard action: {action}")),
            }
        }
        _ => Err(format!("Unknown tool: {name}")),
    }
}

fn handle_rpc(msg: &Value, settings: &Settings) -> Option<Value> {
    let id = msg.get("id")?.clone();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(json!({}));

    let result = match method {
        "initialize" => json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {
                "tools": {"listChanged": false},
                "resources": {"subscribe": false, "listChanged": false},
                "prompts": {"listChanged": false}
            },
            "serverInfo": {"name": "arunex-dretro-mcp", "version": env!("CARGO_PKG_VERSION")},
        }),
        "ping" => json!({}),
        "tools/list" => json!({"tools": tool_definitions()}),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            match run_tool(name, &args, settings) {
                Ok(data) => json!({
                    "content": [{"type": "text", "text": serde_json::to_string_pretty(&data).unwrap_or_default()}],
                    "isError": false,
                }),
                Err(err) => json!({
                    "content": [{"type": "text", "text": format!("Error: {err}")}],
                    "isError": true,
                }),
            }
        }
        "resources/list" => json!({
            "resources": [
                {
                    "uri": "antigravity://conversations/recent",
                    "name": "Recent Antigravity Conversations",
                    "mimeType": "application/json"
                },
                {
                    "uri": "antigravity://plugins",
                    "name": "Installed Antigravity Plugins",
                    "mimeType": "application/json"
                },
                {
                    "uri": "antigravity://sessions/disk",
                    "name": "Local Disk Antigravity Sessions",
                    "mimeType": "application/json"
                }
            ]
        }),
        "resources/read" => {
            let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
            let data = match uri {
                "antigravity://conversations/recent" => run_tool("antigravity_list_conversations", &json!({"pageSize": 20}), settings),
                "antigravity://plugins" => list_plugins_summary(settings),
                "antigravity://sessions/disk" => Ok(list_disk_sessions(30)),
                _ => Err(format!("Unknown resource URI: {uri}")),
            };
            match data {
                Ok(v) => json!({"contents": [{"uri": uri, "mimeType": "application/json", "text": serde_json::to_string_pretty(&v).unwrap_or_default()}]}),
                Err(e) => return Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32602, "message": e}})),
            }
        }
        "prompts/list" => json!({
            "prompts": [
                {
                    "name": "delegate_task",
                    "description": "Delegate an engineering task to Antigravity and wait for results.",
                    "arguments": [{"name": "task", "required": true}]
                },
                {
                    "name": "review_workspace",
                    "description": "Ask Antigravity to review current git changes in the workspace.",
                    "arguments": []
                }
            ]
        }),
        "prompts/get" => {
            let pname = params.get("name").and_then(Value::as_str).unwrap_or("");
            let task = params.pointer("/arguments/task").and_then(Value::as_str).unwrap_or("Inspect the workspace and summarize.");
            let text = match pname {
                "delegate_task" => format!("Call `antigravity_send_task` with prompt: {task}"),
                "review_workspace" => "Call `workspace_git_status` and then delegate a focused review via `antigravity_send_task`.".to_string(),
                _ => return Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32602, "message": format!("Unknown prompt: {pname}")}})),
            };
            json!({"messages": [{"role": "user", "content": {"type": "text", "text": text}}]})
        }
        _ => {
            return Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {"code": -32601, "message": format!("Method not found: {method}")},
            }));
        }
    };

    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

fn run_stdio(settings: &Settings) {
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    for line in stdin.lock().lines() {
        let Ok(raw) = line else { break };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<Value>(trimmed) {
            Ok(msg) => handle_rpc(&msg, settings),
            Err(err) => Some(json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": {"code": -32700, "message": err.to_string()},
            })),
        };
        if let Some(r) = resp {
            let _ = writeln!(stdout, "{r}");
            let _ = stdout.flush();
        }
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn with_cors<R: io::Read>(mut resp: Response<R>) -> Response<R> {
    for (k, v) in [
        ("Access-Control-Allow-Origin", "*"),
        ("Access-Control-Allow-Methods", "GET, POST, OPTIONS"),
        ("Access-Control-Allow-Headers", "Content-Type, Authorization, Mcp-Session-Id"),
    ] {
        if let Ok(h) = Header::from_bytes(k, v) {
            resp.add_header(h);
        }
    }
    resp
}

fn json_response(status: u16, body: Value) -> Response<io::Cursor<Vec<u8>>> {
    let bytes = serde_json::to_vec(&body).unwrap_or_default();
    let header = Header::from_bytes("Content-Type", "application/json; charset=utf-8").unwrap();
    with_cors(Response::from_data(bytes).with_status_code(status).with_header(header))
}

fn run_http(settings: &Settings) {
    let addr = format!("{}:{}", settings.host, settings.port);
    let server = Server::http(&addr).expect("Failed to bind HTTP server");
    eprintln!("Arunex Dretro MCP HTTP server listening on http://{addr}/mcp");

    for mut req in server.incoming_requests() {
        let url = req.url().to_string();
        if *req.method() == Method::Options {
            let _ = req.respond(with_cors(Response::empty(204)));
            continue;
        }
        if *req.method() == Method::Get && url == "/health" {
            let body = json!({
                "ok": true,
                "server": {"name": "arunex-dretro-mcp", "version": env!("CARGO_PKG_VERSION")},
                "lsConfigured": !settings.ls_address.is_empty() && !settings.csrf_token.is_empty(),
                "workspaceRoot": settings.workspace_root.to_string_lossy(),
                "allowFullFs": settings.allow_full_fs,
                "allowDesktop": settings.allow_desktop,
            });
            let _ = req.respond(json_response(200, body));
            continue;
        }
        if *req.method() != Method::Post || url != "/mcp" {
            let _ = req.respond(json_response(404, json!({"error": "Use POST /mcp or GET /health"})));
            continue;
        }
        if !settings.auth_token.is_empty() {
            let expected = format!("Bearer {}", settings.auth_token);
            let got = req
                .headers()
                .iter()
                .find(|h| h.field.equiv("Authorization"))
                .map(|h| h.value.as_str())
                .unwrap_or("");
            if !constant_time_eq(got.as_bytes(), expected.as_bytes()) {
                let _ = req.respond(json_response(401, json!({"error": "Unauthorized"})));
                continue;
            }
        }

        let mut raw = String::new();
        if req.as_reader().read_to_string(&mut raw).is_err() {
            let _ = req.respond(json_response(400, json!({"error": "Invalid body"})));
            continue;
        }
        let msg = match serde_json::from_str::<Value>(&raw) {
            Ok(v) => v,
            Err(err) => {
                let _ = req.respond(json_response(
                    400,
                    json!({"jsonrpc": "2.0", "id": Value::Null, "error": {"code": -32700, "message": err.to_string()}}),
                ));
                continue;
            }
        };

        match handle_rpc(&msg, settings) {
            Some(resp) => {
                let _ = req.respond(json_response(200, resp));
            }
            None => {
                let _ = req.respond(with_cors(Response::empty(202)));
            }
        }
    }
}

fn main() {
    let settings = parse_args();
    if settings.transport == "http" {
        run_http(&settings);
    } else {
        run_stdio(&settings);
    }
}

//! Antigravity Agent Client Protocol (`agy acp`) stdio JSON-RPC client.

use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

pub const VOICE_SYSTEM_APPEND: &str = "Live voice session (agy-voice): your replies are shown in the terminal and spoken aloud by local TTS. Keep spoken prose concise, natural, and conversational. Put code, file paths, CLI commands, diffs, and tables in markdown for the screen without spelling out raw flags, paths, URLs, or commit hashes in prose. Stay quiet while tools execute instead of narrating every step; speak only meaningful updates or the final answer.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SelectOption {
    pub id: String,
    pub label: String,
    pub group: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BackendConfigState {
    pub model_id: String,
    pub model_label: String,
    pub available_models: Vec<SelectOption>,
    pub thinking_id: String,
    pub thinking_label: String,
    pub available_thinking: Vec<SelectOption>,
}

#[derive(Clone, Debug)]
pub struct PermissionOption {
    pub option_id: String,
    pub name: String,
}

#[derive(Clone, Debug)]
pub struct PermissionRequest {
    pub rpc_id: Value,
    pub title: String,
    pub kind: String,
    pub detail: Option<String>,
    pub options: Vec<PermissionOption>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryRole {
    User,
    Assistant,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub cwd: String,
    pub updated_at: String,
    pub favorite: bool,
    pub is_automated: bool,
}

#[derive(Clone, Debug)]
pub enum AcpEvent {
    Ready {
        session_id: String,
        model_label: Option<String>,
    },
    ConfigUpdate(BackendConfigState),
    SessionsList(Vec<SessionSummary>),
    SessionSwitched {
        session_id: String,
        title: Option<String>,
    },
    HistoryMessage {
        role: HistoryRole,
        text: String,
        merge_prev: bool,
    },
    TextDelta(String),
    Thinking,
    ToolCall {
        id: String,
        title: String,
        status: String,
    },
    Usage {
        used: u64,
        size: u64,
    },
    Title(String),
    PermissionRequest(PermissionRequest),
    TurnComplete {
        stop_reason: String,
        error: Option<String>,
    },
    Error(String),
    Disconnected,
}

struct ReplayState {
    rpc_id: u64,
    is_new_session: bool,
    merge_assistant: bool,
}

pub struct AcpClient {
    child: Mutex<Child>,
    stdin: Arc<Mutex<ChildStdin>>,
    cwd_str: String,
    session_id: Arc<Mutex<String>>,
    next_id: Arc<AtomicU64>,
    active_prompt_id: Arc<Mutex<Option<u64>>>,
    replay_state: Arc<Mutex<Option<ReplayState>>>,
    events_tx: mpsc::Sender<AcpEvent>,
}

impl AcpClient {
    pub fn start(
        cwd: &Path,
        model_override: Option<&str>,
        effort_override: Option<&str>,
        skip_permissions: bool,
        events_tx: mpsc::Sender<AcpEvent>,
    ) -> Result<Self> {
        let mut cmd = Command::new("agy");
        cmd.arg("acp");
        if skip_permissions {
            cmd.arg("--dangerously-skip-permissions");
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("failed to spawn `agy acp`")?;

        let mut stdin = child
            .stdin
            .take()
            .context("`agy acp` did not provide stdin")?;
        let stdout = child
            .stdout
            .take()
            .context("`agy acp` did not provide stdout")?;
        let mut reader = BufReader::new(stdout);

        // 1. JSON-RPC initialize
        write_json_line(
            &mut stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": 1,
                    "clientCapabilities": {},
                    "clientInfo": {
                        "name": "agy-voice",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }
            }),
        )?;
        let init_resp = read_response_for_id(&mut reader, 1)?;
        if let Some(err) = init_resp.get("error") {
            bail!("`agy acp` initialize error: {err}");
        }

        // 2. JSON-RPC session/new
        let cwd_str = cwd.to_str().context("non-UTF-8 workspace path")?;
        write_json_line(
            &mut stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "session/new",
                "params": {
                    "cwd": cwd_str,
                    "mcpServers": [],
                    "_meta": {
                        "antigravity": {
                            "systemPrompt": {
                                "append": VOICE_SYSTEM_APPEND
                            }
                        }
                    }
                }
            }),
        )?;
        let new_resp = read_response_for_id(&mut reader, 2)?;
        if let Some(err) = new_resp.get("error") {
            bail!("`agy acp` session/new error: {err}");
        }
        let result = new_resp
            .get("result")
            .context("missing `result` in session/new response")?;
        let session_id = result
            .get("sessionId")
            .and_then(Value::as_str)
            .context("missing `sessionId` in session/new response")?
            .to_string();

        let mut config_state = parse_config_options_container(result).unwrap_or_default();
        if config_state.model_label.is_empty()
            && let Some(fallback_id) = result
                .pointer("/models/currentModelId")
                .and_then(Value::as_str)
        {
            config_state.model_id = fallback_id.to_string();
            config_state.model_label = fallback_id.to_string();
        }

        let mut next_id = 3u64;
        let mut suffix_effort: Option<String> = None;

        // 3. Optional model override
        if let Some(raw_model) = model_override {
            if let Some((base_model, inferred_effort)) =
                resolve_acp_model_option(raw_model, &config_state.available_models)
            {
                suffix_effort = inferred_effort;
                if base_model != config_state.model_id {
                    let id = next_id;
                    next_id += 1;
                    write_json_line(
                        &mut stdin,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "method": "session/set_config_option",
                            "params": {
                                "sessionId": session_id,
                                "configId": "model",
                                "value": base_model
                            }
                        }),
                    )?;
                    let resp = read_response_for_id(&mut reader, id)?;
                    if let Some(res) = resp.get("result")
                        && let Some(updated) = parse_config_options_container(res)
                    {
                        config_state = updated;
                    }
                }
            } else {
                let id = next_id;
                next_id += 1;
                write_json_line(
                    &mut stdin,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "method": "session/set_model",
                        "params": {
                            "sessionId": session_id,
                            "modelId": raw_model
                        }
                    }),
                )?;
                let resp = read_response_for_id(&mut reader, id)?;
                if resp.get("error").is_none() {
                    config_state.model_id = raw_model.to_string();
                    config_state.model_label = raw_model.to_string();
                }
            }
        }

        // 4. Optional reasoning effort (`thought_level`) override
        let desired_effort = effort_override.or(suffix_effort.as_deref());
        if let Some(effort) = desired_effort
            && (config_state.available_thinking.is_empty()
                || config_state
                    .available_thinking
                    .iter()
                    .any(|o| o.id == effort))
            && config_state.thinking_id != effort
        {
            let id = next_id;
            next_id += 1;
            write_json_line(
                &mut stdin,
                &json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": "session/set_config_option",
                    "params": {
                        "sessionId": session_id,
                        "configId": "thought_level",
                        "value": effort
                    }
                }),
            )?;
            let resp = read_response_for_id(&mut reader, id)?;
            if let Some(res) = resp.get("result")
                && let Some(updated) = parse_config_options_container(res)
            {
                config_state = updated;
            }
        }

        let ready_label = (!config_state.model_label.is_empty())
            .then(|| config_state.model_label.clone());
        let _ = events_tx.send(AcpEvent::Ready {
            session_id: session_id.clone(),
            model_label: ready_label,
        });
        let _ = events_tx.send(AcpEvent::SessionSwitched {
            session_id: session_id.clone(),
            title: Some("New voice session".to_string()),
        });
        if !config_state.available_models.is_empty() || !config_state.model_label.is_empty() {
            let _ = events_tx.send(AcpEvent::ConfigUpdate(config_state));
        }

        // Request initial `/resume` session catalog asynchronously.
        let list_id = next_id;
        next_id += 1;
        let _ = write_json_line(
            &mut stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": list_id,
                "method": "session/list",
                "params": {
                    "cwd": cwd_str
                }
            }),
        );

        let shared_stdin = Arc::new(Mutex::new(stdin));
        let shared_session_id = Arc::new(Mutex::new(session_id));
        let shared_next_id = Arc::new(AtomicU64::new(next_id));
        let active_prompt_id = Arc::new(Mutex::new(None));
        let replay_state = Arc::new(Mutex::new(None));
        let cwd_owned = cwd_str.to_string();

        let reader_stdin = Arc::clone(&shared_stdin);
        let reader_session_id = Arc::clone(&shared_session_id);
        let reader_next_id = Arc::clone(&shared_next_id);
        let active_prompt_reader = Arc::clone(&active_prompt_id);
        let reader_replay = Arc::clone(&replay_state);
        let reader_cwd = cwd_owned.clone();
        let reader_events_tx = events_tx.clone();

        thread::spawn(move || {
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) => {
                        let _ = reader_events_tx.send(AcpEvent::Disconnected);
                        break;
                    }
                    Ok(_) => {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        match serde_json::from_str::<Value>(trimmed) {
                            Ok(msg) => {
                                handle_incoming_message(
                                    &msg,
                                    &reader_session_id,
                                    &active_prompt_reader,
                                    &reader_replay,
                                    Some((&reader_stdin, &reader_next_id, reader_cwd.as_str())),
                                    &reader_events_tx,
                                );
                            }
                            Err(e) => {
                                let _ = reader_events_tx
                                    .send(AcpEvent::Error(format!("ACP JSON parse error: {e}")));
                            }
                        }
                    }
                    Err(e) => {
                        let _ =
                            reader_events_tx.send(AcpEvent::Error(format!("ACP read error: {e}")));
                        let _ = reader_events_tx.send(AcpEvent::Disconnected);
                        break;
                    }
                }
            }
        });

        Ok(Self {
            child: Mutex::new(child),
            stdin: shared_stdin,
            cwd_str: cwd_owned,
            session_id: shared_session_id,
            next_id: shared_next_id,
            active_prompt_id,
            replay_state,
            events_tx,
        })
    }

    pub fn active_session_id(&self) -> String {
        self.session_id.lock().unwrap().clone()
    }

    pub fn refresh_sessions(&self) -> Result<()> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/list",
            "params": {
                "cwd": self.cwd_str
            }
        });
        let mut stdin = self.stdin.lock().unwrap();
        write_json_line(&mut stdin, &payload)
    }

    pub fn resume_session(&self, target_session_id: &str) -> Result<()> {
        let trimmed = target_session_id.trim();
        if trimmed.is_empty() {
            bail!("empty session ID");
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        {
            *self.active_prompt_id.lock().unwrap() = None;
            *self.session_id.lock().unwrap() = trimmed.to_string();
            *self.replay_state.lock().unwrap() = Some(ReplayState {
                rpc_id: id,
                is_new_session: false,
                merge_assistant: false,
            });
        }
        let _ = self.events_tx.send(AcpEvent::SessionSwitched {
            session_id: trimmed.to_string(),
            title: None,
        });
        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/load",
            "params": {
                "sessionId": trimmed,
                "cwd": self.cwd_str,
                "mcpServers": [],
                "_meta": {
                    "antigravity": {
                        "systemPrompt": {
                            "append": VOICE_SYSTEM_APPEND
                        }
                    }
                }
            }
        });
        let mut stdin = self.stdin.lock().unwrap();
        write_json_line(&mut stdin, &payload)
    }

    pub fn new_session(&self) -> Result<()> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        {
            *self.active_prompt_id.lock().unwrap() = None;
            *self.replay_state.lock().unwrap() = Some(ReplayState {
                rpc_id: id,
                is_new_session: true,
                merge_assistant: false,
            });
        }
        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/new",
            "params": {
                "cwd": self.cwd_str,
                "mcpServers": [],
                "_meta": {
                    "antigravity": {
                        "systemPrompt": {
                            "append": VOICE_SYSTEM_APPEND
                        }
                    }
                }
            }
        });
        let mut stdin = self.stdin.lock().unwrap();
        write_json_line(&mut stdin, &payload)
    }

    pub fn send_prompt(&self, text: &str) -> Result<()> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        {
            let mut active = self.active_prompt_id.lock().unwrap();
            *active = Some(id);
        }
        let sid = self.active_session_id();
        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/prompt",
            "params": {
                "sessionId": sid,
                "prompt": [
                    {
                        "type": "text",
                        "text": text
                    }
                ]
            }
        });
        let mut stdin = self.stdin.lock().unwrap();
        write_json_line(&mut stdin, &payload)
    }

    pub fn set_model(&self, model_id: &str) -> Result<()> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let sid = self.active_session_id();
        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/set_config_option",
            "params": {
                "sessionId": sid,
                "configId": "model",
                "value": model_id
            }
        });
        let mut stdin = self.stdin.lock().unwrap();
        write_json_line(&mut stdin, &payload)
    }

    pub fn set_thinking(&self, level: &str) -> Result<()> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let sid = self.active_session_id();
        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/set_config_option",
            "params": {
                "sessionId": sid,
                "configId": "thought_level",
                "value": level
            }
        });
        let mut stdin = self.stdin.lock().unwrap();
        write_json_line(&mut stdin, &payload)
    }

    pub fn cancel(&self) -> Result<()> {
        let sid = self.active_session_id();
        let payload = json!({
            "jsonrpc": "2.0",
            "method": "session/cancel",
            "params": {
                "sessionId": sid
            }
        });
        let mut stdin = self.stdin.lock().unwrap();
        write_json_line(&mut stdin, &payload)
    }

    pub fn reply_permission(&self, rpc_id: Value, option_id: Option<&str>) -> Result<()> {
        let outcome = match option_id {
            Some(opt) => json!({ "outcome": "selected", "optionId": opt }),
            None => json!({ "outcome": "cancelled" }),
        };
        let payload = json!({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "result": {
                "outcome": outcome
            }
        });
        let mut stdin = self.stdin.lock().unwrap();
        write_json_line(&mut stdin, &payload)
    }
}

impl Drop for AcpClient {
    fn drop(&mut self) {
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn resolve_acp_model_option(
    raw: &str,
    options: &[SelectOption],
) -> Option<(String, Option<String>)> {
    if options.iter().any(|o| o.id == raw) {
        return Some((raw.to_string(), None));
    }
    for suffix in ["xhigh", "medium", "high", "low"] {
        if let Some(prefix) = raw.strip_suffix(&format!("-{suffix}"))
            && options.iter().any(|o| o.id == prefix)
        {
            return Some((prefix.to_string(), Some(suffix.to_string())));
        }
    }
    None
}

fn parse_config_options_container(container: &Value) -> Option<BackendConfigState> {
    let arr = container.get("configOptions")?.as_array()?;
    let mut state = BackendConfigState::default();

    for item in arr {
        let Some(id) = item.get("id").and_then(Value::as_str) else {
            continue;
        };
        match id {
            "model" => {
                state.model_id = item
                    .get("currentValue")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if let Some(opts) = item.get("options").and_then(Value::as_array) {
                    for opt in opts {
                        let val = opt.get("value").and_then(Value::as_str).unwrap_or("");
                        let name = opt.get("name").and_then(Value::as_str).unwrap_or(val);
                        if !val.is_empty() {
                            state.available_models.push(SelectOption {
                                id: val.to_string(),
                                label: name.to_string(),
                                group: String::new(),
                            });
                        }
                    }
                }
                state.model_label = state
                    .available_models
                    .iter()
                    .find(|o| o.id == state.model_id)
                    .map(|o| o.label.clone())
                    .unwrap_or_else(|| state.model_id.clone());
            }
            "thought_level" => {
                state.thinking_id = item
                    .get("currentValue")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if let Some(opts) = item.get("options").and_then(Value::as_array) {
                    for opt in opts {
                        let val = opt.get("value").and_then(Value::as_str).unwrap_or("");
                        let name = opt.get("name").and_then(Value::as_str).unwrap_or(val);
                        if !val.is_empty() {
                            state.available_thinking.push(SelectOption {
                                id: val.to_string(),
                                label: name.to_string(),
                                group: String::new(),
                            });
                        }
                    }
                }
                state.thinking_label = state
                    .available_thinking
                    .iter()
                    .find(|o| o.id == state.thinking_id)
                    .map(|o| o.label.clone())
                    .unwrap_or_else(|| state.thinking_id.clone());
            }
            _ => {}
        }
    }

    Some(state)
}

fn write_json_line(stdin: &mut ChildStdin, val: &Value) -> Result<()> {
    let serialized = serde_json::to_string(val)?;
    stdin.write_all(serialized.as_bytes())?;
    stdin.write_all(b"\n")?;
    stdin.flush()?;
    Ok(())
}

fn read_response_for_id(
    reader: &mut BufReader<std::process::ChildStdout>,
    id: u64,
) -> Result<Value> {
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            bail!("`agy acp` closed stdout before replying to request id {id}");
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let msg: Value = serde_json::from_str(trimmed)
            .with_context(|| format!("invalid JSON during ACP handshake: {trimmed}"))?;
        if msg.get("id").and_then(Value::as_u64) == Some(id) {
            return Ok(msg);
        }
    }
}

pub fn is_automated_session_title(title: &str) -> bool {
    let trimmed = title.trim();
    trimmed.starts_with("You are running a READ-ONLY proactive background pulse")
        || trimmed.starts_with("Reply with exactly OK")
}

fn parse_sessions_list_result(res: &Value) -> Option<Vec<SessionSummary>> {
    let arr = res.get("sessions")?.as_array()?;
    let mut list: Vec<SessionSummary> = arr
        .iter()
        .filter_map(|item| {
            let id = item.get("sessionId")?.as_str()?.trim().to_string();
            if id.is_empty() {
                return None;
            }
            let raw_title = item
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let title = if raw_title.is_empty() {
                format!("Session {}", &id[..id.len().min(8)])
            } else {
                raw_title.to_string()
            };
            let cwd = item
                .get("cwd")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let updated_at = item
                .get("updatedAt")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let is_automated = is_automated_session_title(&title);
            Some(SessionSummary {
                id,
                title,
                cwd,
                updated_at,
                favorite: false,
                is_automated,
            })
        })
        .collect();
    list.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    Some(list)
}

fn handle_incoming_message(
    msg: &Value,
    active_session_id: &Arc<Mutex<String>>,
    active_prompt_id: &Arc<Mutex<Option<u64>>>,
    replay_state: &Arc<Mutex<Option<ReplayState>>>,
    refresh_ctx: Option<(&Mutex<ChildStdin>, &AtomicU64, &str)>,
    tx: &mpsc::Sender<AcpEvent>,
) {
    // 1. Server-initiated request or notification (`method` field present)
    if let Some(method) = msg.get("method").and_then(Value::as_str) {
        match method {
            "session/update" => {
                if let Some(notif_sid) = msg.pointer("/params/sessionId").and_then(Value::as_str) {
                    let cur_sid = active_session_id.lock().unwrap();
                    if !cur_sid.is_empty() && notif_sid != cur_sid.as_str() {
                        return;
                    }
                }
                if let Some(update) = msg.pointer("/params/update") {
                    let mut rep_guard = replay_state.lock().unwrap();
                    if let Some(rep) = rep_guard.as_mut() {
                        parse_replay_session_update(update, rep, tx);
                    } else {
                        drop(rep_guard);
                        parse_session_update(update, tx);
                    }
                }
            }
            "session/request_permission" => {
                if let Some(req) = parse_permission_request(msg) {
                    let _ = tx.send(AcpEvent::PermissionRequest(req));
                }
            }
            _ => {}
        }
        return;
    }

    // 2. Response to our JSON-RPC requests (`session/prompt`, `session/load`, `session/list`, etc.)
    if let Some(resp_id) = msg.get("id").and_then(Value::as_u64) {
        let completed_replay = {
            let mut rep_guard = replay_state.lock().unwrap();
            if rep_guard.as_ref().map(|r| r.rpc_id) == Some(resp_id) {
                rep_guard.take()
            } else {
                None
            }
        };

        if let Some(rep) = completed_replay {
            if let Some(err) = msg.get("error") {
                let err_msg = err
                    .get("message")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| err.to_string());
                let _ = tx.send(AcpEvent::Error(err_msg));
            } else if let Some(res) = msg.get("result") {
                if let Some(sid) = res.get("sessionId").and_then(Value::as_str) {
                    *active_session_id.lock().unwrap() = sid.to_string();
                    if rep.is_new_session {
                        let _ = tx.send(AcpEvent::SessionSwitched {
                            session_id: sid.to_string(),
                            title: Some("New voice session".to_string()),
                        });
                    }
                }
                if let Some(cfg) = parse_config_options_container(res) {
                    let _ = tx.send(AcpEvent::ConfigUpdate(cfg));
                }
                if let Some((stdin_mtx, next_id, cwd_str)) = refresh_ctx
                    && let Ok(mut w) = stdin_mtx.lock()
                {
                    let list_id = next_id.fetch_add(1, Ordering::Relaxed);
                    let _ = write_json_line(
                        &mut w,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": list_id,
                            "method": "session/list",
                            "params": { "cwd": cwd_str }
                        }),
                    );
                }
            }
            return;
        }

        let is_prompt = {
            let mut active = active_prompt_id.lock().unwrap();
            if *active == Some(resp_id) {
                *active = None;
                true
            } else {
                false
            }
        };
        if is_prompt {
            if let Some(err) = msg.get("error") {
                let err_msg = err
                    .get("message")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| err.to_string());
                let _ = tx.send(AcpEvent::TurnComplete {
                    stop_reason: "error".to_string(),
                    error: Some(err_msg),
                });
            } else {
                let stop_reason = msg
                    .pointer("/result/stopReason")
                    .and_then(Value::as_str)
                    .unwrap_or("end_turn")
                    .to_string();
                let _ = tx.send(AcpEvent::TurnComplete {
                    stop_reason,
                    error: None,
                });
            }
        } else if let Some(err) = msg.get("error") {
            let err_msg = err
                .get("message")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| err.to_string());
            let _ = tx.send(AcpEvent::Error(err_msg));
        } else if let Some(res) = msg.get("result") {
            if let Some(sessions) = parse_sessions_list_result(res) {
                let _ = tx.send(AcpEvent::SessionsList(sessions));
            } else if let Some(cfg) = parse_config_options_container(res) {
                let _ = tx.send(AcpEvent::ConfigUpdate(cfg));
            }
        }
    }
}

fn parse_replay_session_update(
    update: &Value,
    rep: &mut ReplayState,
    tx: &mpsc::Sender<AcpEvent>,
) {
    let Some(kind) = update.get("sessionUpdate").and_then(Value::as_str) else {
        return;
    };
    match kind {
        "user_message_chunk" => {
            rep.merge_assistant = false;
            if let Some(text) = update.pointer("/content/text").and_then(Value::as_str)
                && !text.is_empty()
            {
                let _ = tx.send(AcpEvent::HistoryMessage {
                    role: HistoryRole::User,
                    text: text.to_string(),
                    merge_prev: false,
                });
            }
        }
        "agent_message_chunk" => {
            if let Some(text) = update.pointer("/content/text").and_then(Value::as_str)
                && !text.is_empty()
            {
                let merge_prev = rep.merge_assistant;
                rep.merge_assistant = true;
                let _ = tx.send(AcpEvent::HistoryMessage {
                    role: HistoryRole::Assistant,
                    text: text.to_string(),
                    merge_prev,
                });
            }
        }
        "tool_call" | "tool_call_update" | "agent_thought_chunk" => {
            rep.merge_assistant = false;
        }
        "usage_update" | "session_info_update" | "config_option_update" => {
            parse_session_update(update, tx);
        }
        _ => {}
    }
}

fn parse_session_update(update: &Value, tx: &mpsc::Sender<AcpEvent>) {
    let Some(kind) = update.get("sessionUpdate").and_then(Value::as_str) else {
        return;
    };
    match kind {
        "agent_message_chunk" => {
            if let Some(text) = update.pointer("/content/text").and_then(Value::as_str)
                && !text.is_empty()
            {
                let _ = tx.send(AcpEvent::TextDelta(text.to_string()));
            }
        }
        "agent_thought_chunk" => {
            let _ = tx.send(AcpEvent::Thinking);
        }
        "tool_call" | "tool_call_update" => {
            let id = update
                .get("toolCallId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let title = update
                .get("title")
                .and_then(Value::as_str)
                .or_else(|| update.get("kind").and_then(Value::as_str))
                .unwrap_or("tool")
                .to_string();
            let status = update
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("running")
                .to_string();
            let _ = tx.send(AcpEvent::ToolCall { id, title, status });
        }
        "usage_update" => {
            let used = update.get("used").and_then(Value::as_u64).unwrap_or(0);
            let size = update.get("size").and_then(Value::as_u64).unwrap_or(0);
            let _ = tx.send(AcpEvent::Usage { used, size });
        }
        "session_info_update" => {
            if let Some(title) = update.get("title").and_then(Value::as_str) {
                let _ = tx.send(AcpEvent::Title(title.to_string()));
            }
        }
        "config_option_update" => {
            if let Some(cfg) = parse_config_options_container(update) {
                let _ = tx.send(AcpEvent::ConfigUpdate(cfg));
            }
        }
        _ => {}
    }
}

fn parse_permission_request(msg: &Value) -> Option<PermissionRequest> {
    let rpc_id = msg.get("id")?.clone();
    let params = msg.get("params")?;
    let tool_call = params.get("toolCall");
    let title = tool_call
        .and_then(|t| t.get("title"))
        .and_then(Value::as_str)
        .unwrap_or("Permission requested")
        .to_string();
    let kind = tool_call
        .and_then(|t| t.get("kind"))
        .and_then(Value::as_str)
        .unwrap_or("tool")
        .to_string();
    let detail = tool_call
        .and_then(|t| t.get("rawInput"))
        .map(|v| v.to_string());

    let mut options = Vec::new();
    if let Some(arr) = params.get("options").and_then(Value::as_array) {
        for item in arr {
            let option_id = item
                .get("optionId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(&option_id)
                .to_string();
            if !option_id.is_empty() {
                options.push(PermissionOption { option_id, name });
            }
        }
    }

    Some(PermissionRequest {
        rpc_id,
        title,
        kind,
        detail,
        options,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_agent_message_chunk() {
        let (tx, rx) = mpsc::channel();
        let sid = Arc::new(Mutex::new("abc".to_string()));
        let active = Arc::new(Mutex::new(Some(3)));
        let replay = Arc::new(Mutex::new(None));
        let msg = json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "abc",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "pong" }
                }
            }
        });
        handle_incoming_message(&msg, &sid, &active, &replay, None, &tx);
        match rx.try_recv().unwrap() {
            AcpEvent::TextDelta(t) => assert_eq!(t, "pong"),
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn parses_sessions_list_and_suppresses_tts_on_replay() {
        let list_payload = json!({
            "sessions": [
                {
                    "sessionId": "s1",
                    "title": "You are running a READ-ONLY proactive background pulse for Lucky on Telegram.",
                    "cwd": "/home/rakki",
                    "updatedAt": "2026-11-27T20:00:00Z"
                },
                {
                    "sessionId": "s2",
                    "title": "Install Polyfrost OneClient",
                    "cwd": "/home/rakki/Projects/NixConfig",
                    "updatedAt": "2026-11-27T21:00:00Z"
                }
            ]
        });
        let sessions = parse_sessions_list_result(&list_payload).unwrap();
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].id, "s2");
        assert!(!sessions[0].is_automated);
        assert_eq!(sessions[1].id, "s1");
        assert!(sessions[1].is_automated);

        let (tx, rx) = mpsc::channel();
        let sid = Arc::new(Mutex::new("s2".to_string()));
        let active = Arc::new(Mutex::new(None));
        let replay = Arc::new(Mutex::new(Some(ReplayState {
            rpc_id: 7,
            is_new_session: false,
            merge_assistant: false,
        })));

        let chunk = json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "s2",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "Historical reply" }
                }
            }
        });
        handle_incoming_message(&chunk, &sid, &active, &replay, None, &tx);
        match rx.try_recv().unwrap() {
            AcpEvent::HistoryMessage {
                role,
                text,
                merge_prev,
            } => {
                assert_eq!(role, HistoryRole::Assistant);
                assert_eq!(text, "Historical reply");
                assert!(!merge_prev);
            }
            other => panic!("expected HistoryMessage, got {other:?}"),
        }
    }

    #[test]
    fn parses_permission_request_options() {
        let msg = json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "session/request_permission",
            "params": {
                "toolCall": { "title": "Run cargo test", "kind": "execute" },
                "options": [
                    { "optionId": "allow_once", "name": "Allow once", "kind": "allow_once" },
                    { "optionId": "reject_once", "name": "Reject", "kind": "reject_once" }
                ]
            }
        });
        let req = parse_permission_request(&msg).unwrap();
        assert_eq!(req.title, "Run cargo test");
        assert_eq!(req.options.len(), 2);
        assert_eq!(req.options[0].option_id, "allow_once");
    }

    #[test]
    fn parses_config_options_and_resolves_suffixed_model() {
        let payload = json!({
            "configOptions": [
                {
                    "id": "model",
                    "currentValue": "gemini-4-neon",
                    "options": [
                        { "value": "gemini-4-neon", "name": "Gemini 4 Neon" },
                        { "value": "claude-opus-5-5", "name": "Claude Opus 5.5" },
                        { "value": "gpt-oss-120b-medium", "name": "GPT-OSS 120B (Medium)" }
                    ]
                },
                {
                    "id": "thought_level",
                    "currentValue": "high",
                    "options": [
                        { "value": "low", "name": "Low" },
                        { "value": "medium", "name": "Medium" },
                        { "value": "high", "name": "High" },
                        { "value": "xhigh", "name": "Extra" }
                    ]
                }
            ]
        });
        let cfg = parse_config_options_container(&payload).unwrap();
        assert_eq!(cfg.model_id, "gemini-4-neon");
        assert_eq!(cfg.model_label, "Gemini 4 Neon");
        assert_eq!(cfg.thinking_id, "high");
        assert_eq!(cfg.thinking_label, "High");
        assert_eq!(cfg.available_models.len(), 3);
        assert_eq!(cfg.available_thinking.len(), 4);

        assert_eq!(
            resolve_acp_model_option("gemini-4-neon-medium", &cfg.available_models),
            Some(("gemini-4-neon".to_string(), Some("medium".to_string())))
        );
        assert_eq!(
            resolve_acp_model_option("gpt-oss-120b-medium", &cfg.available_models),
            Some(("gpt-oss-120b-medium".to_string(), None))
        );
    }
}

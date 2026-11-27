//! Pi coding agent (`pi --mode rpc`) stdio NDJSON client, mapping Pi RPC events
//! onto the shared `AcpEvent` stream so `agy-voice` can route between `agy` and `pi`.

use crate::acp::{
    AcpEvent, BackendConfigState, PermissionOption, PermissionRequest, SelectOption,
    VOICE_SYSTEM_APPEND,
};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

const THINKING_ORDER: &[(&str, &str)] = &[
    ("off", "Off"),
    ("minimal", "Minimal"),
    ("low", "Low"),
    ("medium", "Medium"),
    ("high", "High"),
    ("xhigh", "Extra"),
    ("max", "Max"),
];

#[derive(Clone, Debug)]
struct PiModelMeta {
    provider: String,
    id: String,
    name: String,
    context_window: u64,
    thinking_levels: Vec<SelectOption>,
}

impl PiModelMeta {
    fn composite_id(&self) -> String {
        format!("{}/{}", self.provider, self.id)
    }
}

pub struct PiClient {
    child: Mutex<Child>,
    stdin: Arc<Mutex<ChildStdin>>,
    next_id: AtomicU64,
}

impl PiClient {
    pub fn start(cwd: &Path, events_tx: mpsc::Sender<AcpEvent>) -> Result<Self> {
        let enabled_globs = read_pi_enabled_model_globs();

        let mut child = Command::new("pi")
            .args([
                "--mode",
                "rpc",
                "--append-system-prompt",
                VOICE_SYSTEM_APPEND,
            ])
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("failed to spawn `pi --mode rpc`")?;

        let mut stdin = child
            .stdin
            .take()
            .context("`pi --mode rpc` did not provide stdin")?;
        let stdout = child
            .stdout
            .take()
            .context("`pi --mode rpc` did not provide stdout")?;
        let mut reader = BufReader::new(stdout);

        // Request both initial session state and catalog of available models.
        write_json_line(&mut stdin, &json!({ "id": "init_state", "type": "get_state" }))?;
        write_json_line(
            &mut stdin,
            &json!({ "id": "init_models", "type": "get_available_models" }),
        )?;

        let mut line = String::new();
        let mut state_data: Option<Value> = None;
        let mut catalog_models: Vec<PiModelMeta> = Vec::new();
        let mut got_models = false;

        while state_data.is_none() || !got_models {
            line.clear();
            let n = reader.read_line(&mut line)?;
            if n == 0 {
                bail!("`pi --mode rpc` closed stdout before returning initial state");
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(msg) = serde_json::from_str::<Value>(trimmed)
                && msg.get("type").and_then(Value::as_str) == Some("response")
            {
                match msg.get("id").and_then(Value::as_str) {
                    Some("init_state") => {
                        state_data = msg.get("data").cloned();
                    }
                    Some("init_models") => {
                        if let Some(arr) = msg.pointer("/data/models").and_then(Value::as_array) {
                            catalog_models = arr.iter().filter_map(parse_pi_model_meta).collect();
                        }
                        got_models = true;
                    }
                    _ => {}
                }
            }
        }

        let init_data = state_data.unwrap_or(Value::Null);
        let scoped_catalog = filter_and_sort_pi_models(&catalog_models, &enabled_globs);
        let (cfg, init_window) = build_pi_config_state(&init_data, &scoped_catalog);

        let _ = events_tx.send(AcpEvent::Ready {
            session_id: "pi-rpc".to_string(),
            model_label: (!cfg.model_label.is_empty()).then(|| cfg.model_label.clone()),
        });
        let _ = events_tx.send(AcpEvent::ConfigUpdate(cfg));
        if init_window > 0 {
            let _ = events_tx.send(AcpEvent::Usage {
                used: 0,
                size: init_window,
            });
        }

        let context_window = Arc::new(AtomicU64::new(init_window));
        let last_used_tokens = Arc::new(AtomicU64::new(0));
        let shared_catalog = Arc::new(Mutex::new(scoped_catalog));
        let shared_stdin = Arc::new(Mutex::new(stdin));

        let reader_window = Arc::clone(&context_window);
        let reader_used = Arc::clone(&last_used_tokens);
        let reader_catalog = Arc::clone(&shared_catalog);
        let reader_stdin = Arc::clone(&shared_stdin);

        thread::spawn(move || {
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) => {
                        let _ = events_tx.send(AcpEvent::Disconnected);
                        break;
                    }
                    Ok(_) => {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        match serde_json::from_str::<Value>(trimmed) {
                            Ok(msg) => handle_pi_event(
                                &msg,
                                &reader_window,
                                &reader_used,
                                &reader_catalog,
                                Some(&reader_stdin),
                                &events_tx,
                            ),
                            Err(e) => {
                                let _ = events_tx
                                    .send(AcpEvent::Error(format!("Pi RPC JSON error: {e}")));
                            }
                        }
                    }
                    Err(e) => {
                        let _ = events_tx.send(AcpEvent::Error(format!("Pi RPC read error: {e}")));
                        let _ = events_tx.send(AcpEvent::Disconnected);
                        break;
                    }
                }
            }
        });

        Ok(Self {
            child: Mutex::new(child),
            stdin: shared_stdin,
            next_id: AtomicU64::new(1),
        })
    }

    pub fn send_prompt(&self, text: &str) -> Result<()> {
        let mut stdin = self.stdin.lock().unwrap();
        write_json_line(
            &mut stdin,
            &json!({
                "type": "prompt",
                "message": text
            }),
        )
    }

    pub fn set_model(&self, composite_id: &str) -> Result<()> {
        let (provider, model_id) = composite_id
            .split_once('/')
            .context("Pi model ID must be in `provider/modelId` format")?;
        let seq = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut stdin = self.stdin.lock().unwrap();
        write_json_line(
            &mut stdin,
            &json!({
                "id": format!("set_model_{seq}"),
                "type": "set_model",
                "provider": provider,
                "modelId": model_id
            }),
        )
    }

    pub fn set_thinking(&self, level: &str) -> Result<()> {
        let seq = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut stdin = self.stdin.lock().unwrap();
        write_json_line(
            &mut stdin,
            &json!({
                "id": format!("set_thinking_{seq}"),
                "type": "set_thinking_level",
                "level": level
            }),
        )
    }

    pub fn cancel(&self) -> Result<()> {
        let mut stdin = self.stdin.lock().unwrap();
        write_json_line(&mut stdin, &json!({ "type": "abort" }))
    }

    pub fn reply_ui(&self, req_id: Value, option_id: Option<&str>) -> Result<()> {
        let payload = match option_id {
            Some("__confirm_yes__") => json!({
                "type": "extension_ui_response",
                "id": req_id,
                "confirmed": true
            }),
            Some("__confirm_no__") => json!({
                "type": "extension_ui_response",
                "id": req_id,
                "confirmed": false
            }),
            Some(val) => json!({
                "type": "extension_ui_response",
                "id": req_id,
                "value": val
            }),
            None => json!({
                "type": "extension_ui_response",
                "id": req_id,
                "cancelled": true
            }),
        };
        let mut stdin = self.stdin.lock().unwrap();
        write_json_line(&mut stdin, &payload)
    }
}

impl Drop for PiClient {
    fn drop(&mut self) {
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn read_pi_enabled_model_globs() -> Vec<String> {
    let Some(home) = std::env::var_os("HOME") else {
        return Vec::new();
    };
    let settings_path = PathBuf::from(home).join(".pi/agent/settings.json");
    let Ok(raw) = std::fs::read_to_string(settings_path) else {
        return Vec::new();
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    val.get("enabledModels")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern
        .chars()
        .map(|c| c.to_ascii_lowercase())
        .collect();
    let t: Vec<char> = text.chars().map(|c| c.to_ascii_lowercase()).collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn provider_rank(provider: &str) -> u8 {
    match provider {
        "openai-codex" => 0,
        "ollama" => 1,
        "anthropic" => 2,
        "hyper" => 3,
        "deepseek" => 4,
        "openai" => 5,
        _ => 6,
    }
}

fn filter_and_sort_pi_models(models: &[PiModelMeta], globs: &[String]) -> Vec<PiModelMeta> {
    let mut filtered: Vec<PiModelMeta> = if globs.is_empty() {
        models.to_vec()
    } else {
        let matched: Vec<PiModelMeta> = models
            .iter()
            .filter(|m| {
                let comp = m.composite_id();
                globs
                    .iter()
                    .any(|g| wildcard_match(g, &comp) || wildcard_match(g, &m.id))
            })
            .cloned()
            .collect();
        if matched.is_empty() {
            models.to_vec()
        } else {
            matched
        }
    };

    // Group preferred daily-driver providers first, newest model IDs first within a provider.
    filtered.sort_by(|a, b| {
        provider_rank(&a.provider)
            .cmp(&provider_rank(&b.provider))
            .then_with(|| a.provider.cmp(&b.provider))
            .then_with(|| b.id.cmp(&a.id))
    });
    filtered
}

fn thinking_label_for(id: &str) -> String {
    THINKING_ORDER
        .iter()
        .find(|&&(k, _)| k == id)
        .map(|&(_, label)| label.to_string())
        .unwrap_or_else(|| id.to_string())
}

fn extract_pi_thinking_levels(model: &Value) -> Vec<SelectOption> {
    let reasoning = model
        .get("reasoning")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let supports_effort = model
        .pointer("/compat/supportsReasoningEffort")
        .and_then(Value::as_bool)
        .unwrap_or(true);

    if !reasoning || !supports_effort {
        return Vec::new();
    }

    if let Some(map) = model.get("thinkingLevelMap").and_then(Value::as_object)
        && !map.is_empty()
    {
        let mut opts = Vec::new();
        for &(key, label) in THINKING_ORDER {
            if map.contains_key(key) {
                opts.push(SelectOption {
                    id: key.to_string(),
                    label: label.to_string(),
                    group: String::new(),
                });
            }
        }
        if !opts.is_empty() {
            return opts;
        }
    }

    // Default Pi reasoning tiers when `thinkingLevelMap` is omitted on a reasoning model.
    THINKING_ORDER[..5]
        .iter()
        .map(|&(k, label)| SelectOption {
            id: k.to_string(),
            label: label.to_string(),
            group: String::new(),
        })
        .collect()
}

fn parse_pi_model_meta(model: &Value) -> Option<PiModelMeta> {
    let provider = model.get("provider")?.as_str()?.to_string();
    let id = model.get("id")?.as_str()?.to_string();
    if provider.is_empty() || id.is_empty() {
        return None;
    }
    let name = model
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(&id)
        .to_string();
    let context_window = model
        .get("contextWindow")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let thinking_levels = extract_pi_thinking_levels(model);
    Some(PiModelMeta {
        provider,
        id,
        name,
        context_window,
        thinking_levels,
    })
}

fn build_pi_config_state(
    state_data: &Value,
    catalog: &[PiModelMeta],
) -> (BackendConfigState, u64) {
    let active_meta = state_data.get("model").and_then(parse_pi_model_meta);
    let mut available_models: Vec<SelectOption> = catalog
        .iter()
        .map(|m| SelectOption {
            id: m.composite_id(),
            label: m.name.clone(),
            group: m.provider.clone(),
        })
        .collect();

    let (model_id, model_label, window, mut available_thinking) = if let Some(m) = active_meta {
        let comp = m.composite_id();
        if !available_models.iter().any(|o| o.id == comp) {
            available_models.insert(
                0,
                SelectOption {
                    id: comp.clone(),
                    label: m.name.clone(),
                    group: m.provider.clone(),
                },
            );
        }
        (comp, m.name, m.context_window, m.thinking_levels)
    } else {
        (String::new(), "pi rpc".to_string(), 0, Vec::new())
    };

    let raw_thinking = state_data
        .get("thinkingLevel")
        .and_then(Value::as_str)
        .unwrap_or("");
    let (thinking_id, thinking_label) = if available_thinking.is_empty() {
        (String::new(), String::new())
    } else {
        if !raw_thinking.is_empty() && !available_thinking.iter().any(|o| o.id == raw_thinking) {
            available_thinking.push(SelectOption {
                id: raw_thinking.to_string(),
                label: thinking_label_for(raw_thinking),
                group: String::new(),
            });
        }
        let tid = if raw_thinking.is_empty() {
            available_thinking[0].id.clone()
        } else {
            raw_thinking.to_string()
        };
        let tlabel = available_thinking
            .iter()
            .find(|o| o.id == tid)
            .map(|o| o.label.clone())
            .unwrap_or_else(|| thinking_label_for(&tid));
        (tid, tlabel)
    };

    (
        BackendConfigState {
            model_id,
            model_label,
            available_models,
            thinking_id,
            thinking_label,
            available_thinking,
        },
        window,
    )
}

fn write_json_line(stdin: &mut ChildStdin, val: &Value) -> Result<()> {
    let serialized = serde_json::to_string(val)?;
    stdin.write_all(serialized.as_bytes())?;
    stdin.write_all(b"\n")?;
    stdin.flush()?;
    Ok(())
}

fn handle_pi_event(
    msg: &Value,
    context_window: &AtomicU64,
    last_used_tokens: &AtomicU64,
    catalog: &Mutex<Vec<PiModelMeta>>,
    stdin: Option<&Mutex<ChildStdin>>,
    tx: &mpsc::Sender<AcpEvent>,
) {
    let Some(ev_type) = msg.get("type").and_then(Value::as_str) else {
        return;
    };

    match ev_type {
        "message_update" => {
            if let Some(sub) = msg.get("assistantMessageEvent") {
                match sub.get("type").and_then(Value::as_str) {
                    Some("text_delta") => {
                        if let Some(delta) = sub.get("delta").and_then(Value::as_str)
                            && !delta.is_empty()
                        {
                            let _ = tx.send(AcpEvent::TextDelta(delta.to_string()));
                        }
                    }
                    Some("thinking_start" | "thinking_delta") => {
                        let _ = tx.send(AcpEvent::Thinking);
                    }
                    _ => {}
                }
            }
        }
        "tool_execution_start" => {
            let id = msg
                .get("toolCallId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let title = msg
                .get("toolName")
                .and_then(Value::as_str)
                .unwrap_or("tool")
                .to_string();
            let _ = tx.send(AcpEvent::ToolCall {
                id,
                title,
                status: "running".to_string(),
            });
        }
        "tool_execution_end" => {
            let id = msg
                .get("toolCallId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let title = msg
                .get("toolName")
                .and_then(Value::as_str)
                .unwrap_or("tool")
                .to_string();
            let is_err = msg.get("isError").and_then(Value::as_bool).unwrap_or(false);
            let _ = tx.send(AcpEvent::ToolCall {
                id,
                title,
                status: if is_err { "failed" } else { "completed" }.to_string(),
            });
        }
        "message_end" => {
            if let Some(used) = msg
                .pointer("/message/usage/totalTokens")
                .and_then(Value::as_u64)
                && used > 0
            {
                last_used_tokens.store(used, Ordering::Relaxed);
                let _ = tx.send(AcpEvent::Usage {
                    used,
                    size: context_window.load(Ordering::Relaxed),
                });
            }
        }
        "agent_end" => {
            let _ = tx.send(AcpEvent::TurnComplete {
                stop_reason: "end_turn".to_string(),
                error: None,
            });
        }
        "response" => {
            if msg.get("success").and_then(Value::as_bool) == Some(false) {
                let err = msg
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("Pi RPC command failed")
                    .to_string();
                let _ = tx.send(AcpEvent::Error(err));
            } else {
                match msg.get("command").and_then(Value::as_str) {
                    Some("set_model" | "set_thinking_level") => {
                        if let Some(stdin_mtx) = stdin
                            && let Ok(mut w) = stdin_mtx.lock()
                        {
                            let _ = write_json_line(
                                &mut w,
                                &json!({ "id": "sync_state", "type": "get_state" }),
                            );
                        }
                    }
                    Some("get_state") => {
                        if let Some(data) = msg.get("data") {
                            let cat = catalog.lock().unwrap();
                            let (cfg, window) = build_pi_config_state(data, &cat);
                            drop(cat);
                            let _ = tx.send(AcpEvent::ConfigUpdate(cfg));
                            if window > 0 {
                                context_window.store(window, Ordering::Relaxed);
                                let _ = tx.send(AcpEvent::Usage {
                                    used: last_used_tokens.load(Ordering::Relaxed),
                                    size: window,
                                });
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        "extension_ui_request" => {
            if let Some(req) = parse_pi_ui_request(msg) {
                let _ = tx.send(AcpEvent::PermissionRequest(req));
            }
        }
        _ => {}
    }
}

fn parse_pi_ui_request(msg: &Value) -> Option<PermissionRequest> {
    let id = msg.get("id")?.clone();
    let method = msg.get("method").and_then(Value::as_str)?;
    match method {
        "select" => {
            let title = msg
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("Select an option")
                .to_string();
            let mut options = Vec::new();
            if let Some(arr) = msg.get("options").and_then(Value::as_array) {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        options.push(PermissionOption {
                            option_id: s.to_string(),
                            name: s.to_string(),
                        });
                    } else if let Some(val) = item.get("value").and_then(Value::as_str) {
                        let label = item.get("label").and_then(Value::as_str).unwrap_or(val);
                        options.push(PermissionOption {
                            option_id: val.to_string(),
                            name: label.to_string(),
                        });
                    }
                }
            }
            if options.is_empty() {
                return None;
            }
            Some(PermissionRequest {
                rpc_id: id,
                title,
                kind: "pi select".to_string(),
                detail: None,
                options,
            })
        }
        "confirm" => {
            let title = msg
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("Confirm")
                .to_string();
            let detail = msg
                .get("message")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            Some(PermissionRequest {
                rpc_id: id,
                title,
                kind: "pi confirm".to_string(),
                detail,
                options: vec![
                    PermissionOption {
                        option_id: "__confirm_yes__".to_string(),
                        name: "Yes".to_string(),
                    },
                    PermissionOption {
                        option_id: "__confirm_no__".to_string(),
                        name: "No".to_string(),
                    },
                ],
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pi_text_delta_and_agent_end() {
        let (tx, rx) = mpsc::channel();
        let window = AtomicU64::new(200_000);
        let used = AtomicU64::new(0);
        let cat = Mutex::new(Vec::new());
        let delta_msg = json!({
            "type": "message_update",
            "assistantMessageEvent": {
                "type": "text_delta",
                "delta": "pong"
            }
        });
        handle_pi_event(&delta_msg, &window, &used, &cat, None, &tx);
        match rx.try_recv().unwrap() {
            AcpEvent::TextDelta(t) => assert_eq!(t, "pong"),
            other => panic!("unexpected event: {other:?}"),
        }

        handle_pi_event(&json!({ "type": "agent_end" }), &window, &used, &cat, None, &tx);
        match rx.try_recv().unwrap() {
            AcpEvent::TurnComplete { stop_reason, error } => {
                assert_eq!(stop_reason, "end_turn");
                assert!(error.is_none());
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn parses_pi_select_ui_request() {
        let msg = json!({
            "type": "extension_ui_request",
            "id": "req-1",
            "method": "select",
            "title": "Favorite color?",
            "options": ["Red", "Blue", "Purple"]
        });
        let req = parse_pi_ui_request(&msg).unwrap();
        assert_eq!(req.title, "Favorite color?");
        assert_eq!(req.options.len(), 3);
        assert_eq!(req.options[2].option_id, "Purple");
    }

    #[test]
    fn filters_and_orders_pi_models_and_thinking() {
        let raw_codex = json!({
            "provider": "openai-codex",
            "id": "gpt-6.2-sol",
            "name": "GPT-6.2 Sol",
            "reasoning": true,
            "contextWindow": 500000,
            "thinkingLevelMap": { "off": null, "low": "low", "medium": "medium", "high": "high", "xhigh": "xhigh" }
        });
        let raw_ollama = json!({
            "provider": "ollama",
            "id": "qwen3.8:27b-q4_K_M",
            "name": "qwen3.8:27b-q4_K_M",
            "reasoning": true,
            "contextWindow": 65536,
            "compat": { "supportsReasoningEffort": false }
        });
        let raw_other = json!({
            "provider": "cursor-account-2",
            "id": "composer-2",
            "name": "Composer 2",
            "reasoning": false
        });
        let all = vec![
            parse_pi_model_meta(&raw_other).unwrap(),
            parse_pi_model_meta(&raw_ollama).unwrap(),
            parse_pi_model_meta(&raw_codex).unwrap(),
        ];
        let globs = vec!["gpt-6*".to_string(), "ollama/*".to_string()];
        let filtered = filter_and_sort_pi_models(&all, &globs);
        assert_eq!(filtered.len(), 2);
        assert_eq!(filtered[0].composite_id(), "openai-codex/gpt-6.2-sol");
        assert_eq!(filtered[0].thinking_levels.len(), 5);
        assert_eq!(filtered[1].composite_id(), "ollama/qwen3.8:27b-q4_K_M");
        assert!(filtered[1].thinking_levels.is_empty());
    }
}

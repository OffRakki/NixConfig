use crate::sessions::find_pi_session_file;
use crate::state::Backend;
use anyhow::{Context, Result, anyhow};
use serde::Deserialize;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader as TokioBufReader};
use tokio::process::Command;
use tokio::sync::{oneshot, watch};

#[derive(Debug, Clone)]
pub struct RunnerConfig {
    pub agy_bin: String,
    pub pi_bin: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveProgress {
    pub thinking: String,
    pub status: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct RunOutcome {
    pub response: String,
    pub session_id: Option<String>,
    pub thinking: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AgyJsonOutput {
    conversation_id: Option<String>,
    status: Option<String>,
    response: Option<String>,
    error: Option<String>,
}

#[allow(clippy::too_many_arguments)]
pub async fn run_prompt(
    cfg: &RunnerConfig,
    backend: Backend,
    session_id: Option<&str>,
    thinking_level: Option<&str>,
    workdir: &Path,
    prompt: &str,
    progress_tx: Option<watch::Sender<LiveProgress>>,
    mut cancel_rx: oneshot::Receiver<()>,
) -> Result<RunOutcome> {
    let pre_lines = match (backend, session_id) {
        (Backend::Agy, Some(id)) => agy_transcript_path(id)
            .map(|p| count_file_lines(&p))
            .unwrap_or(0),
        (Backend::Pi, Some(id)) => pi_session_path(id)
            .map(|p| count_file_lines(&p))
            .unwrap_or(0),
        _ => 0,
    };

    let (mut cmd, active_session_id) = match backend {
        Backend::Agy => {
            let mut c = Command::new(&cfg.agy_bin);
            c.arg("--output-format")
                .arg("stream-json")
                .arg("--mode")
                .arg("auto");
            if let Some(level) = thinking_level {
                let agy_effort = match level {
                    "off" | "minimal" => "low",
                    other => other,
                };
                c.arg("--effort").arg(agy_effort);
            }
            if let Some(conv) = session_id {
                c.arg("--conversation").arg(conv);
            }
            c.arg("-p").arg(prompt);
            (c, session_id.map(str::to_string))
        }
        Backend::Pi => {
            let sid = session_id
                .map(str::to_string)
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            let mut c = Command::new(&cfg.pi_bin);
            c.arg("-p")
                .arg("--mode")
                .arg("json")
                .arg("--session-id")
                .arg(&sid);
            if let Some(level) = thinking_level {
                c.arg("--thinking").arg(level);
            }
            c.arg("--").arg(prompt);
            (c, Some(sid))
        }
    };

    cmd.current_dir(workdir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = cmd
        .spawn()
        .with_context(|| format!("failed to spawn {backend} in {}", workdir.display()))?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let stream_session_init = active_session_id.clone();
    let stdout_task = tokio::spawn(async move {
        let mut collected = String::new();
        let mut live = LiveProgress::default();
        let mut discovered_conv_id = stream_session_init;

        if let Some(out) = stdout_pipe {
            let mut lines = TokioBufReader::new(out).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if !collected.is_empty() {
                    collected.push('\n');
                }
                collected.push_str(&line);

                if let Some(tx) = &progress_tx {
                    let changed = match backend {
                        Backend::Agy => update_agy_live_progress(
                            &line,
                            &mut discovered_conv_id,
                            pre_lines,
                            &mut live,
                        ),
                        Backend::Pi => update_pi_live_progress(&line, &mut live),
                    };
                    if changed {
                        let _ = tx.send(live.clone());
                    }
                }
            }
        }
        collected
    });

    let stderr_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(mut err) = stderr_pipe {
            let _ = err.read_to_end(&mut buf).await;
        }
        String::from_utf8_lossy(&buf).into_owned()
    });

    let status = tokio::select! {
        res = child.wait() => res.context("failed while waiting for backend process")?,
        _ = &mut cancel_rx => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err(anyhow!("Cancelled."));
        }
    };

    let stdout = stdout_task.await.unwrap_or_default();
    let stderr = stderr_task.await.unwrap_or_default();

    if !status.success() {
        let detail = tail_text(
            if !stderr.trim().is_empty() {
                &stderr
            } else {
                &stdout
            },
            1200,
        );
        return Err(anyhow!("{backend} exited with status {status}\n{detail}"));
    }

    match backend {
        Backend::Agy => {
            let mut outcome = parse_agy_output(&stdout, active_session_id)?;
            if let Some(ref cid) = outcome.session_id
                && let Some(path) = agy_transcript_path(cid)
                && let Some(t) = read_agy_thinking_since(&path, pre_lines)
            {
                outcome.thinking = Some(t);
            }
            Ok(outcome)
        }
        Backend::Pi => {
            let mut outcome = parse_pi_json_output(&stdout, active_session_id.clone());
            if outcome.thinking.is_none()
                && let Some(t) = active_session_id
                    .as_deref()
                    .and_then(pi_session_path)
                    .and_then(|p| read_pi_thinking_since(&p, pre_lines))
            {
                outcome.thinking = Some(t);
            }
            Ok(outcome)
        }
    }
}

fn update_agy_live_progress(
    line: &str,
    conv_id: &mut Option<String>,
    pre_lines: usize,
    live: &mut LiveProgress,
) -> bool {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(line) else {
        return false;
    };
    let mut changed = false;

    if let Some(cid) = val
        .get("conversation_id")
        .and_then(|v| v.as_str())
        .or_else(|| {
            val.get("step_update")
                .and_then(|s| s.get("conversation_id"))
                .and_then(|v| v.as_str())
        })
        && conv_id.is_none()
    {
        *conv_id = Some(cid.to_string());
    }

    if val.get("event").and_then(|v| v.as_str()) == Some("step_update")
        && let Some(su) = val.get("step_update")
    {
        if let Some(delta) = su.get("thinking_delta").and_then(|v| v.as_str())
            && !delta.is_empty()
        {
            live.thinking.push_str(delta);
            changed = true;
        }
        if let Some(step_type) = su.get("step_type").and_then(|v| v.as_str()) {
            let state = su.get("state").and_then(|v| v.as_str()).unwrap_or("");
            let new_status = match step_type {
                "user_input" => None,
                "agent_response" => Some("writing reply".to_string()),
                other if state == "ACTIVE" => Some(other.replace('_', " ")),
                _ => None,
            };
            if new_status.is_some() && live.status != new_status {
                live.status = new_status;
                changed = true;
            }
            // Refresh accumulated thinking from transcript.jsonl as steps finish.
            if state == "DONE"
                && let Some(cid) = conv_id.as_deref()
                && let Some(path) = agy_transcript_path(cid)
                && let Some(t) = read_agy_thinking_since(&path, pre_lines)
                && t != live.thinking
            {
                live.thinking = t;
                changed = true;
            }
        }
    }

    changed
}

fn update_pi_live_progress(line: &str, live: &mut LiveProgress) -> bool {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(line) else {
        return false;
    };
    match val.get("type").and_then(|v| v.as_str()) {
        Some("message_update") => {
            let Some(ev) = val.get("assistantMessageEvent") else {
                return false;
            };
            match ev.get("type").and_then(|v| v.as_str()) {
                Some("thinking_delta") => {
                    if let Some(delta) = ev.get("delta").and_then(|v| v.as_str())
                        && !delta.is_empty()
                    {
                        live.thinking.push_str(delta);
                        return true;
                    }
                }
                Some("text_start") if live.status.as_deref() != Some("writing reply") => {
                    live.status = Some("writing reply".into());
                    return true;
                }
                _ => {}
            }
        }
        Some("tool_execution_start") => {
            if let Some(tool) = val.get("toolName").and_then(|v| v.as_str()) {
                let st = format!("running {tool}");
                if live.status.as_deref() != Some(st.as_str()) {
                    live.status = Some(st);
                    return true;
                }
            }
        }
        _ => {}
    }
    false
}

fn parse_pi_json_output(stdout: &str, session_id: Option<String>) -> RunOutcome {
    let mut final_text: Option<String> = None;
    let mut thinking_parts: Vec<String> = Vec::new();
    let mut streamed_text = String::new();

    for line in stdout.lines() {
        let Ok(val) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        match val.get("type").and_then(|v| v.as_str()) {
            Some("message_update") => {
                if let Some(ev) = val.get("assistantMessageEvent")
                    && ev.get("type").and_then(|v| v.as_str()) == Some("text_delta")
                    && let Some(delta) = ev.get("delta").and_then(|v| v.as_str())
                {
                    streamed_text.push_str(delta);
                }
            }
            Some("message_end") => {
                if let Some(msg) = val.get("message")
                    && msg.get("role").and_then(|v| v.as_str()) == Some("assistant")
                    && let Some(arr) = msg.get("content").and_then(|v| v.as_array())
                {
                    let mut text_blocks = Vec::new();
                    for item in arr {
                        match item.get("type").and_then(|v| v.as_str()) {
                            Some("text") => {
                                if let Some(t) = item.get("text").and_then(|v| v.as_str())
                                    && !t.trim().is_empty()
                                {
                                    text_blocks.push(t.trim().to_string());
                                }
                            }
                            Some("thinking") => {
                                if let Some(t) = item.get("thinking").and_then(|v| v.as_str())
                                    && !t.trim().is_empty()
                                {
                                    thinking_parts.push(t.trim().to_string());
                                }
                            }
                            _ => {}
                        }
                    }
                    if !text_blocks.is_empty() {
                        final_text = Some(text_blocks.join("\n\n"));
                    }
                }
            }
            _ => {}
        }
    }

    let response = normalize_response(final_text.as_deref().unwrap_or(&streamed_text));
    let thinking = if thinking_parts.is_empty() {
        None
    } else {
        Some(thinking_parts.join("\n\n"))
    };

    RunOutcome {
        response,
        session_id,
        thinking,
    }
}

fn agy_transcript_path(session_id: &str) -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    Some(
        home.join(".gemini/antigravity-cli/brain")
            .join(session_id)
            .join(".system_generated/logs/transcript.jsonl"),
    )
}

fn pi_session_path(session_id: &str) -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    find_pi_session_file(&home.join(".pi/agent/sessions"), session_id)
}

fn count_file_lines(path: &Path) -> usize {
    let Ok(file) = File::open(path) else {
        return 0;
    };
    BufReader::new(file).lines().count()
}

fn read_agy_thinking_since(path: &Path, skip_lines: usize) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut parts = Vec::new();
    for line in BufReader::new(file)
        .lines()
        .skip(skip_lines)
        .map_while(Result::ok)
    {
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        if val.get("type").and_then(|v| v.as_str()) == Some("PLANNER_RESPONSE")
            && let Some(t) = val
                .get("thinking")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            parts.push(t.to_string());
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n\n"))
    }
}

fn read_pi_thinking_since(path: &Path, skip_lines: usize) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut parts = Vec::new();
    for line in BufReader::new(file)
        .lines()
        .skip(skip_lines)
        .map_while(Result::ok)
    {
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        if val.get("type").and_then(|v| v.as_str()) != Some("message") {
            continue;
        }
        let Some(msg) = val.get("message") else {
            continue;
        };
        if msg.get("role").and_then(|v| v.as_str()) != Some("assistant") {
            continue;
        }
        if let Some(arr) = msg.get("content").and_then(|v| v.as_array()) {
            for item in arr {
                if item.get("type").and_then(|v| v.as_str()) == Some("thinking")
                    && let Some(t) = item
                        .get("thinking")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                {
                    parts.push(t.to_string());
                }
            }
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n\n"))
    }
}

fn parse_agy_output(stdout: &str, fallback_session: Option<String>) -> Result<RunOutcome> {
    // Support both stream-json (`{"event":"result","result":{...}}`) and single-object JSON.
    for line in stdout.lines().rev() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed)
            && val.get("event").and_then(|v| v.as_str()) == Some("result")
            && let Some(result_obj) = val.get("result")
        {
            let parsed: AgyJsonOutput = serde_json::from_value(result_obj.clone())
                .context("failed to parse agy stream-json result object")?;
            return finalize_agy_output(parsed, fallback_session);
        }
    }

    let trimmed = stdout.trim();
    let json_slice = trimmed
        .lines()
        .rev()
        .find(|line| line.trim_start().starts_with('{'))
        .unwrap_or(trimmed);

    let parsed: AgyJsonOutput = serde_json::from_str(json_slice).with_context(|| {
        format!(
            "failed to parse agy JSON output: {}",
            tail_text(trimmed, 400)
        )
    })?;

    finalize_agy_output(parsed, fallback_session)
}

fn finalize_agy_output(
    parsed: AgyJsonOutput,
    fallback_session: Option<String>,
) -> Result<RunOutcome> {
    if let Some(status) = parsed.status.as_deref()
        && status != "SUCCESS"
    {
        let err_msg = parsed
            .error
            .or(parsed.response)
            .unwrap_or_else(|| format!("agy returned status {status}"));
        return Err(anyhow!(err_msg));
    }

    let response = normalize_response(parsed.response.as_deref().unwrap_or_default());
    Ok(RunOutcome {
        response,
        session_id: parsed.conversation_id.or(fallback_session),
        thinking: None,
    })
}

fn normalize_response(s: &str) -> String {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        "(empty response)".into()
    } else {
        trimmed.to_string()
    }
}

fn tail_text(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    let count = trimmed.chars().count();
    if count <= max_chars {
        trimmed.to_string()
    } else {
        trimmed.chars().skip(count - max_chars).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_agy_output_extracts_conversation_and_response() {
        let raw = r#"{"conversation_id":"abc-123","status":"SUCCESS","response":"pong\n"}"#;
        let out = parse_agy_output(raw, None).expect("valid agy json");
        assert_eq!(
            out,
            RunOutcome {
                response: "pong".into(),
                session_id: Some("abc-123".into()),
                thinking: None,
            }
        );
    }

    #[test]
    fn parse_agy_output_supports_stream_json_result_event() {
        let raw = concat!(
            r#"{"event":"init","conversation_id":"conv-9"}"#,
            "\n",
            r#"{"event":"result","result":{"conversation_id":"conv-9","status":"SUCCESS","response":"hello\n"}}"#
        );
        let out = parse_agy_output(raw, None).expect("valid stream-json");
        assert_eq!(out.session_id.as_deref(), Some("conv-9"));
        assert_eq!(out.response, "hello");
    }

    #[test]
    fn parse_agy_output_handles_leading_noise_and_errors() {
        let raw = "some warning line\n{\"conversation_id\":\"id-1\",\"status\":\"SUCCESS\",\"response\":\"ok\"}";
        let out = parse_agy_output(raw, None).expect("json on last line");
        assert_eq!(out.response, "ok");

        let err_raw = r#"{"status":"ERROR","error":"auth expired"}"#;
        let err = parse_agy_output(err_raw, None).unwrap_err();
        assert!(err.to_string().contains("auth expired"));
    }

    #[test]
    fn parse_pi_json_output_extracts_thinking_and_reply() {
        let raw = concat!(
            r#"{"type":"message_update","assistantMessageEvent":{"type":"thinking_delta","delta":"step 1"}}"#,
            "\n",
            r#"{"type":"message_end","message":{"role":"assistant","content":[{"type":"thinking","thinking":"step 1 reasoning"},{"type":"text","text":"final answer"}]}}"#
        );
        let out = parse_pi_json_output(raw, Some("pi-1".into()));
        assert_eq!(out.response, "final answer");
        assert_eq!(out.thinking.as_deref(), Some("step 1 reasoning"));
    }
}

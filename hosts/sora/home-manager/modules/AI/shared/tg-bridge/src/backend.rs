use crate::sessions::{find_pi_session_file, is_valid_session_id};
use crate::state::Backend;
use anyhow::{Context, Result, anyhow};
use serde::Deserialize;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::oneshot;

#[derive(Debug, Clone)]
pub struct RunnerConfig {
    pub agy_bin: String,
    pub pi_bin: String,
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

pub async fn run_prompt(
    cfg: &RunnerConfig,
    backend: Backend,
    session_id: Option<&str>,
    thinking_level: Option<&str>,
    workdir: &Path,
    prompt: &str,
    mut cancel_rx: oneshot::Receiver<()>,
) -> Result<RunOutcome> {
    if let Some(id) = session_id
        && !is_valid_session_id(id)
    {
        return Err(anyhow!("invalid session id"));
    }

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
                .arg("json")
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
                .arg("text")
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

    let stdout_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(mut out) = stdout_pipe {
            let _ = out.read_to_end(&mut buf).await;
        }
        String::from_utf8_lossy(&buf).into_owned()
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
            {
                outcome.thinking = read_agy_thinking_since(&path, pre_lines);
            }
            Ok(outcome)
        }
        Backend::Pi => {
            let thinking = active_session_id
                .as_deref()
                .and_then(pi_session_path)
                .and_then(|p| read_pi_thinking_since(&p, pre_lines));
            Ok(RunOutcome {
                response: normalize_response(&stdout),
                session_id: active_session_id,
                thinking,
            })
        }
    }
}

fn agy_transcript_path(session_id: &str) -> Option<PathBuf> {
    if !is_valid_session_id(session_id) {
        return None;
    }
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    Some(
        home.join(".gemini/antigravity-cli/brain")
            .join(session_id)
            .join(".system_generated/logs/transcript.jsonl"),
    )
}

fn pi_session_path(session_id: &str) -> Option<PathBuf> {
    if !is_valid_session_id(session_id) {
        return None;
    }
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
    fn parse_agy_output_handles_leading_noise_and_errors() {
        let raw = "some warning line\n{\"conversation_id\":\"id-1\",\"status\":\"SUCCESS\",\"response\":\"ok\"}";
        let out = parse_agy_output(raw, None).expect("json on last line");
        assert_eq!(out.response, "ok");

        let err_raw = r#"{"status":"ERROR","error":"auth expired"}"#;
        let err = parse_agy_output(err_raw, None).unwrap_err();
        assert!(err.to_string().contains("auth expired"));
    }
}

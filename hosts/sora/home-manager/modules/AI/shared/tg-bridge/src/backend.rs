use crate::state::Backend;
use anyhow::{Context, Result, anyhow};
use serde::Deserialize;
use std::path::Path;
use std::process::Stdio;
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
    workdir: &Path,
    prompt: &str,
    mut cancel_rx: oneshot::Receiver<()>,
) -> Result<RunOutcome> {
    let (mut cmd, active_session_id) = match backend {
        Backend::Agy => {
            let mut c = Command::new(&cfg.agy_bin);
            c.arg("--output-format")
                .arg("json")
                .arg("--mode")
                .arg("auto");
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
                .arg(&sid)
                .arg("--")
                .arg(prompt);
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
        use tokio::io::AsyncReadExt;
        let mut buf = Vec::new();
        if let Some(mut out) = stdout_pipe {
            let _ = out.read_to_end(&mut buf).await;
        }
        String::from_utf8_lossy(&buf).into_owned()
    });
    let stderr_task = tokio::spawn(async move {
        use tokio::io::AsyncReadExt;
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
        Backend::Agy => parse_agy_output(&stdout, active_session_id),
        Backend::Pi => Ok(RunOutcome {
            response: normalize_response(&stdout),
            session_id: active_session_id,
        }),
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

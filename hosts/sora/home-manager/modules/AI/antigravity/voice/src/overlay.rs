//! Quickshell Wayland overlay lifecycle manager and headless JSON-lines engine
//! for `agy-voice`.

use crate::acp::{AcpEvent, BackendConfigState, HistoryRole, SelectOption, SessionSummary};
use crate::speech::SentenceStream;
use crate::tui::{AgentStatus, AppState, MicMode, ModalState, Role, RouterBackend};
use crate::{AppEvent, TtsCommand, VoiceRuntime, idle_status, submit_prompt};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};

const SHELL_ID: &str = "agy-voice";
const LOCK_OPERATION_EX: i32 = 2;
const LOCK_OPERATION_UN: i32 = 8;
const SIGTERM: i32 = 15;

unsafe extern "C" {
    fn flock(fd: i32, operation: i32) -> i32;
    fn kill(pid: i32, sig: i32) -> i32;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayAction {
    Toggle,
    Stop,
    ToggleDrawer,
    PttPress,
    PttRelease,
}

#[derive(Deserialize)]
struct QsInstance {
    id: String,
    pid: i32,
    #[serde(default)]
    config_path: String,
}

struct ExclusiveLock {
    file: File,
}

impl ExclusiveLock {
    fn acquire() -> Result<Self> {
        let runtime = env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(env::temp_dir);
        let lock_path = runtime.join("agy-voice.lock");
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(&lock_path)
            .with_context(|| format!("failed to open lock file {}", lock_path.display()))?;
        let rc = unsafe { flock(file.as_raw_fd(), LOCK_OPERATION_EX) };
        if rc != 0 {
            bail!(
                "flock failed on {}: {}",
                lock_path.display(),
                io::Error::last_os_error()
            );
        }
        Ok(Self { file })
    }
}

impl Drop for ExclusiveLock {
    fn drop(&mut self) {
        unsafe {
            let _ = flock(self.file.as_raw_fd(), LOCK_OPERATION_UN);
        }
    }
}

fn pid_alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    let rc = unsafe { kill(pid, 0) };
    rc == 0 || io::Error::last_os_error().raw_os_error() == Some(1)
}

fn resolve_qml_dir() -> Result<PathBuf> {
    if let Some(env_dir) = env::var_os("AGY_VOICE_QML_PATH") {
        let p = PathBuf::from(env_dir);
        if p.join("shell.qml").is_file() {
            return Ok(p);
        }
    }
    if let Ok(exe) = env::current_exe()
        && let Some(bin_dir) = exe.parent()
        && let Some(prefix) = bin_dir.parent()
    {
        let share_qml = prefix.join("share/agy-voice/qml");
        if share_qml.join("shell.qml").is_file() {
            return Ok(share_qml);
        }
    }
    let dev_fallback = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/qml"));
    if dev_fallback.join("shell.qml").is_file() {
        return Ok(dev_fallback);
    }
    bail!("could not locate agy-voice QML directory (set AGY_VOICE_QML_PATH)")
}

fn list_qs_instances(show_dead: bool) -> Vec<QsInstance> {
    let mut cmd = Command::new("qs");
    cmd.args(["list", "--all", "--json"]);
    if show_dead {
        cmd.arg("--show-dead");
    }
    let Ok(out) = cmd
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    serde_json::from_slice::<Vec<QsInstance>>(&out.stdout).unwrap_or_default()
}

fn matches_our_shell(inst: &QsInstance, qml_shell: &Path) -> bool {
    if inst.id == SHELL_ID || inst.config_path.contains("/agy-voice/qml") {
        return true;
    }
    let inst_path = fs::canonicalize(&inst.config_path).unwrap_or_else(|_| PathBuf::from(&inst.config_path));
    let target = fs::canonicalize(qml_shell).unwrap_or_else(|_| qml_shell.to_path_buf());
    inst_path == target
}

fn find_running_instances(qml_dir: &Path) -> Vec<QsInstance> {
    let shell_file = qml_dir.join("shell.qml");
    list_qs_instances(false)
        .into_iter()
        .filter(|inst| matches_our_shell(inst, &shell_file) && pid_alive(inst.pid))
        .collect()
}

fn cleanup_dead_records(qml_dir: &Path) {
    let Some(runtime) = env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from) else {
        return;
    };
    let qs_dir = runtime.join("quickshell");
    if !qs_dir.is_dir() {
        return;
    }
    let shell_file = qml_dir.join("shell.qml");
    let live_ids: HashSet<String> = list_qs_instances(false).into_iter().map(|i| i.id).collect();
    for dead in list_qs_instances(true) {
        if !live_ids.contains(&dead.id) && matches_our_shell(&dead, &shell_file) {
            let _ = fs::remove_dir_all(qs_dir.join("by-id").join(&dead.id));
        }
    }
    for sub in ["by-pid", "by-path", "by-shell"] {
        let dir = qs_dir.join(sub);
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if sub == "by-shell" && path.file_name().and_then(|n| n.to_str()) == Some(SHELL_ID) {
                let is_empty = fs::read_dir(&path)
                    .map(|mut it| it.next().is_none())
                    .unwrap_or(false);
                if is_empty {
                    let _ = fs::remove_dir(&path);
                }
                continue;
            }
            if path.symlink_metadata().map(|m| m.file_type().is_symlink()).unwrap_or(false)
                && fs::metadata(&path).is_err()
            {
                let _ = fs::remove_file(&path);
            }
        }
    }
}

fn call_qs_ipc(pid: i32, method: &str) -> bool {
    Command::new("qs")
        .args([
            "ipc",
            "--pid",
            &pid.to_string(),
            "call",
            "voice",
            method,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn stop_instances(instances: &[QsInstance], qml_dir: &Path) {
    for inst in instances {
        let _ = call_qs_ipc(inst.pid, "quit");
    }
    let deadline = Instant::now() + Duration::from_millis(350);
    while Instant::now() < deadline {
        if instances.iter().all(|i| !pid_alive(i.pid)) {
            cleanup_dead_records(qml_dir);
            return;
        }
        thread::sleep(Duration::from_millis(25));
    }
    for inst in instances {
        if pid_alive(inst.pid) {
            unsafe {
                let _ = kill(inst.pid, SIGTERM);
            }
        }
    }
    let term_deadline = Instant::now() + Duration::from_millis(250);
    while Instant::now() < term_deadline {
        if instances.iter().all(|i| !pid_alive(i.pid)) {
            break;
        }
        thread::sleep(Duration::from_millis(25));
    }
    cleanup_dead_records(qml_dir);
}

pub fn run_overlay_cli(
    action: OverlayAction,
    foreground: bool,
    engine_args: &[String],
) -> Result<()> {
    let qml_dir = resolve_qml_dir()?;
    let _lock = ExclusiveLock::acquire()?;
    let running = find_running_instances(&qml_dir);

    match action {
        OverlayAction::Stop => {
            if !running.is_empty() {
                stop_instances(&running, &qml_dir);
            } else {
                cleanup_dead_records(&qml_dir);
            }
            return Ok(());
        }
        OverlayAction::PttRelease => {
            if let Some(first) = running.first() {
                let _ = call_qs_ipc(first.pid, "pttRelease");
            }
            return Ok(());
        }
        OverlayAction::PttPress => {
            if let Some(first) = running.first() {
                if running.len() > 1 {
                    stop_instances(&running[1..], &qml_dir);
                }
                if call_qs_ipc(first.pid, "pttPress") {
                    return Ok(());
                }
            }
            // Not running yet: launch overlay ready to listen.
        }
        OverlayAction::ToggleDrawer => {
            if let Some(first) = running.first() {
                if running.len() > 1 {
                    stop_instances(&running[1..], &qml_dir);
                }
                if call_qs_ipc(first.pid, "toggleDrawer") {
                    return Ok(());
                }
            }
        }
        OverlayAction::Toggle => {
            if !running.is_empty() {
                stop_instances(&running, &qml_dir);
                return Ok(());
            }
        }
    }

    cleanup_dead_records(&qml_dir);

    let self_bin = env::current_exe()
        .ok()
        .map(|exe| {
            // Nix `wrapProgram` renames `agy-voice` -> `.agy-voice-wrapped`; prefer the outer wrapper
            // so child `--engine` runs always inherit wrapped PATH tools (`curl`, `whisper-server`, `pw-cat`).
            if let Some(name) = exe.file_name().and_then(|s| s.to_str())
                && let Some(stripped) = name.strip_prefix('.').and_then(|s| s.strip_suffix("-wrapped"))
                && let Some(parent) = exe.parent()
            {
                let wrapper = parent.join(stripped);
                if wrapper.is_file() {
                    return wrapper.to_string_lossy().into_owned();
                }
            }
            exe.to_string_lossy().into_owned()
        })
        .unwrap_or_else(|| "agy-voice".to_string());
    let encoded_args = serde_json::to_string(engine_args)?;

    let mut cmd = Command::new("qs");
    cmd.arg("-p")
        .arg(&qml_dir)
        .arg("-n")
        .env("AGY_VOICE_BIN", &self_bin)
        .env("AGY_VOICE_ENGINE_ARGS", &encoded_args);

    if action == OverlayAction::ToggleDrawer {
        cmd.env("AGY_VOICE_START_EXPANDED", "1");
    }

    if foreground {
        drop(_lock);
        let status = cmd.status().context("failed to run `qs` in foreground")?;
        cleanup_dead_records(&qml_dir);
        if !status.success() {
            bail!("quickshell exited with status {status}");
        }
        Ok(())
    } else {
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        cmd.spawn().context("failed to spawn `qs` overlay")?;
        Ok(())
    }
}

// ============================================================================
// Headless JSON-Lines Voice & Agent Engine (`agy-voice --engine`)
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum EngineCommand {
    SubmitPrompt { text: String },
    ToggleMute,
    ToggleDuplex,
    ToggleMode,
    SwitchRouter,
    SetModel { model_id: String },
    SetThinking { level: String },
    CycleModel,
    CycleThinking,
    RefreshSessions,
    ResumeSession { id: String },
    ToggleFavorite { id: String },
    PttToggle,
    PttPress,
    PttRelease,
    StopSpeaking,
    Cancel,
    ReplyModal { option_id: Option<String> },
    Quit,
}

#[derive(Serialize)]
struct ModalOptionDto {
    option_id: String,
    name: String,
}

#[derive(Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum UiEvent<'a> {
    State {
        status: &'static str,
        router: &'static str,
        mic_mode: &'static str,
        muted: bool,
        ptt_active: bool,
        duplex: bool,
        session_title: &'a str,
        model_id: &'a str,
        model_label: &'a str,
        thinking_id: &'a str,
        thinking_label: &'a str,
        tokens_used: u64,
        tokens_limit: u64,
        active_tool: &'a str,
        notice: &'a str,
    },
    Config {
        model_id: &'a str,
        model_label: &'a str,
        models: &'a [SelectOption],
        thinking_id: &'a str,
        thinking_label: &'a str,
        thinking_levels: &'a [SelectOption],
    },
    Sessions {
        active_id: &'a str,
        title: &'a str,
        sessions: &'a [SessionSummary],
    },
    TranscriptReset,
    Rms {
        level: f32,
    },
    Caption {
        role: &'static str,
        text: String,
        streaming: bool,
    },
    EntryUpsert {
        index: usize,
        role: &'static str,
        text: &'a str,
        streaming: bool,
    },
    Modal {
        active: bool,
        rpc_id: &'a Value,
        title: &'a str,
        kind: &'a str,
        detail: &'a str,
        options: Vec<ModalOptionDto>,
    },
}

struct GlobalPttHold {
    started_at: Instant,
    interrupted_something: bool,
    was_muted_before: bool,
}

fn status_slug(status: AgentStatus) -> &'static str {
    match status {
        AgentStatus::Starting => "starting",
        AgentStatus::Listening => "listening",
        AgentStatus::HearingSpeech => "hearing_speech",
        AgentStatus::RecordingPtt => "recording_ptt",
        AgentStatus::Transcribing => "transcribing",
        AgentStatus::Thinking => "thinking",
        AgentStatus::Speaking => "speaking",
        AgentStatus::Muted => "muted",
    }
}

fn mode_slug(mode: MicMode) -> &'static str {
    match mode {
        MicMode::Vad => "vad",
        MicMode::Ptt => "ptt",
    }
}

fn role_slug(role: Role) -> &'static str {
    match role {
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
        Role::System => "system",
    }
}

fn emit_json(out: &mut impl Write, event: &UiEvent<'_>) {
    if let Ok(line) = serde_json::to_string(event) {
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }
}

pub fn emit_boot_notice(
    router: RouterBackend,
    mic_mode: MicMode,
    duplex: bool,
    notice: &str,
) {
    let mut stdout = io::stdout().lock();
    emit_json(
        &mut stdout,
        &UiEvent::State {
            status: "starting",
            router: router.label(),
            mic_mode: mode_slug(mic_mode),
            muted: false,
            ptt_active: false,
            duplex,
            session_title: "Antigravity Voice",
            model_id: "",
            model_label: match router {
                RouterBackend::Agy => "agy acp",
                RouterBackend::Pi => "pi rpc",
            },
            thinking_id: "",
            thinking_label: "",
            tokens_used: 0,
            tokens_limit: 0,
            active_tool: "",
            notice,
        },
    );
}

fn emit_state(
    out: &mut impl Write,
    state: &AppState,
    cfg: &BackendConfigState,
    active_tool: &str,
) {
    emit_json(
        out,
        &UiEvent::State {
            status: status_slug(state.status),
            router: state.router.label(),
            mic_mode: mode_slug(state.mic_mode),
            muted: state.muted,
            ptt_active: state.ptt_active,
            duplex: state.duplex,
            session_title: &state.session_title,
            model_id: &cfg.model_id,
            model_label: &state.model_label,
            thinking_id: &cfg.thinking_id,
            thinking_label: &state.thinking_label,
            tokens_used: state.tokens_used,
            tokens_limit: state.tokens_limit,
            active_tool,
            notice: state.notice.as_deref().unwrap_or(""),
        },
    );
}

fn emit_config(out: &mut impl Write, cfg: &BackendConfigState) {
    emit_json(
        out,
        &UiEvent::Config {
            model_id: &cfg.model_id,
            model_label: &cfg.model_label,
            models: &cfg.available_models,
            thinking_id: &cfg.thinking_id,
            thinking_label: &cfg.thinking_label,
            thinking_levels: &cfg.available_thinking,
        },
    );
}

fn emit_sessions(out: &mut impl Write, router: &crate::BackendRouter) {
    emit_json(
        out,
        &UiEvent::Sessions {
            active_id: router.active_session_id(),
            title: router.active_session_title(),
            sessions: router.active_sessions(),
        },
    );
}

fn emit_entry(out: &mut impl Write, state: &AppState, idx: usize) {
    if let Some(entry) = state.entries.get(idx) {
        let streaming = state.streaming_assistant == Some(idx);
        emit_json(
            out,
            &UiEvent::EntryUpsert {
                index: idx,
                role: role_slug(entry.role),
                text: &entry.text,
                streaming,
            },
        );
    }
}

fn emit_modal(out: &mut impl Write, state: &AppState) {
    if let Some(m) = &state.modal {
        let options = m
            .request
            .options
            .iter()
            .map(|o| ModalOptionDto {
                option_id: o.option_id.clone(),
                name: o.name.clone(),
            })
            .collect();
        emit_json(
            out,
            &UiEvent::Modal {
                active: true,
                rpc_id: &m.request.rpc_id,
                title: &m.request.title,
                kind: &m.request.kind,
                detail: m.request.detail.as_deref().unwrap_or(""),
                options,
            },
        );
    } else {
        emit_json(
            out,
            &UiEvent::Modal {
                active: false,
                rpc_id: &Value::Null,
                title: "",
                kind: "",
                detail: "",
                options: Vec::new(),
            },
        );
    }
}

/// Formats markdown/text into a crisp single-line subtitle for the compact pill.
fn clean_caption_snippet(raw: &str, max_chars: usize, tail_bias: bool) -> String {
    let mut cleaned = String::with_capacity(raw.len().min(256));
    let mut in_fence = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            if !in_fence {
                in_fence = true;
                if !cleaned.ends_with(' ') && !cleaned.is_empty() {
                    cleaned.push(' ');
                }
                cleaned.push_str("[code in drawer ▲] ");
            } else {
                in_fence = false;
            }
            continue;
        }
        if in_fence || trimmed.is_empty() {
            continue;
        }
        if !cleaned.is_empty() && !cleaned.ends_with(' ') {
            cleaned.push(' ');
        }
        cleaned.push_str(trimmed);
    }

    // Collapse markdown links `[label](url)` -> `label`.
    let mut collapsed = String::with_capacity(cleaned.len());
    let chars: Vec<char> = cleaned.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '['
            && let Some(close_bracket) = chars[i + 1..].iter().position(|&c| c == ']')
        {
            let bracket_end = i + 1 + close_bracket;
            if bracket_end + 1 < chars.len()
                && chars[bracket_end + 1] == '('
                && let Some(close_paren) = chars[bracket_end + 2..].iter().position(|&c| c == ')')
            {
                for &ch in &chars[i + 1..bracket_end] {
                    collapsed.push(ch);
                }
                i = bracket_end + 2 + close_paren + 1;
                continue;
            }
        }
        if chars[i] != '`' && chars[i] != '*' {
            collapsed.push(chars[i]);
        }
        i += 1;
    }

    let trimmed = collapsed.trim();
    let count = trimmed.chars().count();
    if count <= max_chars {
        return trimmed.to_string();
    }
    if tail_bias {
        let skip = count.saturating_sub(max_chars);
        let tail: String = trimmed.chars().skip(skip).collect();
        format!("…{}", tail.trim_start())
    } else {
        let head: String = trimmed.chars().take(max_chars).collect();
        format!("{}…", head.trim_end())
    }
}

pub fn run_engine(mut rt: VoiceRuntime, max_spoken_chars: usize) -> Result<()> {
    // Spawn stdin reader forwarding JSON-line commands from Quickshell `Process`.
    let cmd_tx = rt.app_tx.clone();
    thread::spawn(move || {
        let stdin = io::stdin();
        let reader = BufReader::new(stdin.lock());
        for line in reader.lines() {
            let Ok(line) = line else {
                break;
            };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(cmd) = serde_json::from_str::<EngineCommand>(trimmed)
                && cmd_tx.send(AppEvent::EngineCmd(cmd)).is_err()
            {
                return;
            }
        }
        let _ = cmd_tx.send(AppEvent::StdinClosed);
    });

    let mut state = AppState::new(rt.initial_backend, rt.initial_mode, rt.duplex);
    let mut sentences = SentenceStream::new(max_spoken_chars);
    let mut turn_active = false;
    let mut active_tools: Vec<(String, String)> = Vec::new();
    let mut ptt_hold: Option<GlobalPttHold> = None;

    let mut pending_config_toast = false;
    let mut last_rms_emit = Instant::now() - Duration::from_secs(1);
    let mut last_rms_val: f32 = -1.0;

    {
        let mut out = io::stdout().lock();
        let cfg = rt.router.active_config();
        emit_config(&mut out, cfg);
        emit_sessions(&mut out, &rt.router);
        emit_state(&mut out, &state, cfg, "");
    }

    loop {
        let ev = match rt.app_rx.recv_timeout(Duration::from_millis(250)) {
            Ok(ev) => ev,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                // Safety guard: never leave global hold-to-talk stuck >25s if keyup was missed.
                if let Some(hold) = &ptt_hold
                    && hold.started_at.elapsed() > Duration::from_secs(25)
                {
                    let was_muted_before = hold.was_muted_before;
                    ptt_hold = None;
                    state.ptt_active = false;
                    rt.mic_ctrl.ptt_active.store(false, Ordering::Relaxed);
                    state.muted = was_muted_before;
                    rt.mic_ctrl.muted.store(state.muted, Ordering::Relaxed);
                    state.status = AgentStatus::Transcribing;
                    let mut out = io::stdout().lock();
                    let tool_label = active_tools.last().map(|(_, t)| t.as_str()).unwrap_or("");
                    emit_state(&mut out, &state, rt.router.active_config(), tool_label);
                }
                continue;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        };

        let mut out = io::stdout().lock();
        let mut dirty_state = false;

        match ev {
            AppEvent::StdinClosed => break,
            AppEvent::EngineCmd(cmd) => match cmd {
                EngineCommand::Quit => break,
                EngineCommand::SubmitPrompt { text } => {
                    if !text.trim().is_empty() && !turn_active {
                        state.notice = None;
                        submit_prompt(
                            &text,
                            &rt.router,
                            &mut state,
                            &mut sentences,
                            &rt.tts_cancel,
                            &mut turn_active,
                        );
                        let idx = state.entries.len().saturating_sub(1);
                        emit_entry(&mut out, &state, idx);
                        emit_json(
                            &mut out,
                            &UiEvent::Caption {
                                role: "user",
                                text: clean_caption_snippet(&text, 150, false),
                                streaming: false,
                            },
                        );
                        dirty_state = true;
                    }
                }
                EngineCommand::ToggleMute => {
                    ptt_hold = None;
                    if state.ptt_active {
                        rt.mic_ctrl.ptt_discard.store(true, Ordering::Relaxed);
                        state.ptt_active = false;
                        rt.mic_ctrl.ptt_active.store(false, Ordering::Relaxed);
                    }
                    state.muted = !state.muted;
                    rt.mic_ctrl.muted.store(state.muted, Ordering::Relaxed);
                    if !turn_active && !rt.mic_ctrl.is_speaking.load(Ordering::Relaxed) {
                        state.status = idle_status(&state);
                    }
                    dirty_state = true;
                }
                EngineCommand::ToggleDuplex => {
                    state.duplex = !state.duplex;
                    rt.mic_ctrl.duplex.store(state.duplex, Ordering::Relaxed);
                    state.notice = Some(if state.duplex {
                        "Duplex barge-in ON (headphones)".to_string()
                    } else {
                        "Duplex barge-in OFF (speaker-safe)".to_string()
                    });
                    dirty_state = true;
                }
                EngineCommand::ToggleMode => {
                    ptt_hold = None;
                    state.mic_mode = match state.mic_mode {
                        MicMode::Vad => MicMode::Ptt,
                        MicMode::Ptt => MicMode::Vad,
                    };
                    if state.ptt_active {
                        rt.mic_ctrl.ptt_discard.store(true, Ordering::Relaxed);
                        state.ptt_active = false;
                        rt.mic_ctrl.ptt_active.store(false, Ordering::Relaxed);
                    }
                    *rt.mic_ctrl.mode.lock().unwrap() = state.mic_mode;
                    state.notice = Some(match state.mic_mode {
                        MicMode::Vad => "Hands-free Silero VAD active".to_string(),
                        MicMode::Ptt => "Push-to-Talk active (Super+Shift+A)".to_string(),
                    });
                    if !turn_active && !rt.mic_ctrl.is_speaking.load(Ordering::Relaxed) {
                        state.status = idle_status(&state);
                    }
                    dirty_state = true;
                }
                EngineCommand::SwitchRouter => {
                    if turn_active {
                        state.notice = Some("Cancel active turn before switching router".to_string());
                    } else {
                        let target = state.router.other();
                        match rt.router.switch_to(target) {
                            Ok(()) => {
                                state.router = target;
                                let cfg = rt.router.active_config().clone();
                                state.model_label = rt.router.active_model_label();
                                state.thinking_label = cfg.thinking_label.clone();
                                state.session_title =
                                    rt.router.active_session_title().to_string();
                                let (used, size) = rt.router.active_usage();
                                state.tokens_used = used;
                                state.tokens_limit = size;
                                state.notice = Some(format!("Routing prompts to [{}]", target.label()));
                                state.push_entry(
                                    Role::System,
                                    format!("Switched router -> [{}]", target.label()),
                                );
                                emit_entry(&mut out, &state, state.entries.len() - 1);
                                if !cfg.available_models.is_empty() || !cfg.model_id.is_empty() {
                                    emit_config(&mut out, &cfg);
                                }
                                emit_sessions(&mut out, &rt.router);
                            }
                            Err(e) => {
                                state.notice =
                                    Some(format!("Failed to start [{}]: {e}", target.label()));
                            }
                        }
                    }
                    dirty_state = true;
                }
                EngineCommand::SetModel { model_id } => {
                    if turn_active {
                        state.notice =
                            Some("Cancel active turn before changing model".to_string());
                    } else {
                        match rt.router.set_model(&model_id) {
                            Ok(()) => {
                                pending_config_toast = true;
                            }
                            Err(e) => {
                                state.notice = Some(format!("Failed to set model: {e}"));
                            }
                        }
                    }
                    dirty_state = true;
                }
                EngineCommand::SetThinking { level } => {
                    if turn_active {
                        state.notice =
                            Some("Cancel active turn before changing thinking level".to_string());
                    } else {
                        match rt.router.set_thinking(&level) {
                            Ok(()) => {
                                pending_config_toast = true;
                            }
                            Err(e) => {
                                state.notice = Some(format!("Failed to set thinking: {e}"));
                            }
                        }
                    }
                    dirty_state = true;
                }
                EngineCommand::CycleModel => {
                    if turn_active {
                        state.notice =
                            Some("Cancel active turn before changing model".to_string());
                    } else {
                        match rt.router.cycle_model() {
                            Ok(Some(_)) => {
                                pending_config_toast = true;
                            }
                            Ok(None) => {
                                state.notice = Some("No alternative models available".to_string());
                            }
                            Err(e) => {
                                state.notice = Some(format!("Failed to cycle model: {e}"));
                            }
                        }
                    }
                    dirty_state = true;
                }
                EngineCommand::CycleThinking => {
                    if turn_active {
                        state.notice =
                            Some("Cancel active turn before changing thinking level".to_string());
                    } else {
                        match rt.router.cycle_thinking() {
                            Ok(Some(_)) => {
                                pending_config_toast = true;
                            }
                            Ok(None) => {
                                state.notice = Some(
                                    "Current model uses fixed thinking configuration".to_string(),
                                );
                            }
                            Err(e) => {
                                state.notice = Some(format!("Failed to cycle thinking: {e}"));
                            }
                        }
                    }
                    dirty_state = true;
                }
                EngineCommand::RefreshSessions => {
                    let _ = rt.router.refresh_sessions();
                    emit_sessions(&mut out, &rt.router);
                }
                EngineCommand::ResumeSession { id } => {
                    if turn_active {
                        let _ = rt.router.cancel();
                        turn_active = false;
                        active_tools.clear();
                    }
                    rt.tts_cancel.store(true, Ordering::Relaxed);
                    sentences.clear();
                    match rt.router.resume_session(&id) {
                        Ok(()) => {
                            state.notice = None;
                        }
                        Err(e) => {
                            state.notice = Some(format!("Failed to load session: {e}"));
                            dirty_state = true;
                        }
                    }
                }
                EngineCommand::ToggleFavorite { id } => {
                    rt.router.toggle_favorite(&id);
                    emit_sessions(&mut out, &rt.router);
                }
                EngineCommand::PttToggle => {
                    ptt_hold = None;
                    rt.tts_cancel.store(true, Ordering::Relaxed);
                    state.ptt_active = !state.ptt_active;
                    rt.mic_ctrl
                        .ptt_active
                        .store(state.ptt_active, Ordering::Relaxed);
                    if state.ptt_active {
                        state.muted = false;
                        rt.mic_ctrl.muted.store(false, Ordering::Relaxed);
                        state.status = AgentStatus::RecordingPtt;
                    } else if !turn_active {
                        state.status = AgentStatus::Transcribing;
                    }
                    dirty_state = true;
                }
                EngineCommand::PttPress => {
                    if ptt_hold.is_none() {
                        // If PTT was already latched on by an earlier tap, a press stops & sends it.
                        if state.ptt_active {
                            state.ptt_active = false;
                            rt.mic_ctrl.ptt_active.store(false, Ordering::Relaxed);
                            if !turn_active {
                                state.status = AgentStatus::Transcribing;
                            }
                            dirty_state = true;
                        } else {
                            let mut interrupted = false;
                            if rt.mic_ctrl.is_speaking.load(Ordering::Relaxed)
                                || state.status == AgentStatus::Speaking
                            {
                                rt.tts_cancel.store(true, Ordering::Relaxed);
                                sentences.clear();
                                interrupted = true;
                            } else if turn_active {
                                let _ = rt.router.cancel();
                                sentences.clear();
                                interrupted = true;
                            }

                            let was_muted = state.muted;
                            state.muted = false;
                            rt.mic_ctrl.muted.store(false, Ordering::Relaxed);
                            rt.mic_ctrl.ptt_discard.store(false, Ordering::Relaxed);
                            state.ptt_active = true;
                            rt.mic_ctrl.ptt_active.store(true, Ordering::Relaxed);
                            state.status = AgentStatus::RecordingPtt;
                            ptt_hold = Some(GlobalPttHold {
                                started_at: Instant::now(),
                                interrupted_something: interrupted,
                                was_muted_before: was_muted,
                            });
                            dirty_state = true;
                        }
                    }
                }
                EngineCommand::PttRelease => {
                    if let Some(hold) = ptt_hold.take() {
                        let held = hold.started_at.elapsed();
                        if held >= Duration::from_millis(250) {
                            // True hold-to-talk release: flush recorded utterance immediately to Whisper!
                            state.ptt_active = false;
                            rt.mic_ctrl.ptt_active.store(false, Ordering::Relaxed);
                            state.muted = hold.was_muted_before;
                            rt.mic_ctrl.muted.store(state.muted, Ordering::Relaxed);
                            if !turn_active {
                                state.status = AgentStatus::Transcribing;
                            }
                        } else if hold.interrupted_something {
                            // Quick tap while speaking/thinking acted as instant interrupt.
                            rt.mic_ctrl.ptt_discard.store(true, Ordering::Relaxed);
                            state.ptt_active = false;
                            rt.mic_ctrl.ptt_active.store(false, Ordering::Relaxed);
                            state.muted = hold.was_muted_before;
                            rt.mic_ctrl.muted.store(state.muted, Ordering::Relaxed);
                            state.notice = Some("Interrupted".to_string());
                            if !turn_active {
                                state.status = idle_status(&state);
                            }
                        } else if state.mic_mode == MicMode::Ptt {
                            // Quick tap in PTT mode latches PTT recording ON until next tap.
                            state.ptt_active = true;
                            state.status = AgentStatus::RecordingPtt;
                        } else {
                            // Quick tap in idle VAD mode toggles mute/unmute cleanly.
                            rt.mic_ctrl.ptt_discard.store(true, Ordering::Relaxed);
                            state.ptt_active = false;
                            rt.mic_ctrl.ptt_active.store(false, Ordering::Relaxed);
                            state.muted = !hold.was_muted_before;
                            rt.mic_ctrl.muted.store(state.muted, Ordering::Relaxed);
                            state.status = idle_status(&state);
                        }
                        dirty_state = true;
                    }
                }
                EngineCommand::StopSpeaking => {
                    rt.tts_cancel.store(true, Ordering::Relaxed);
                    sentences.clear();
                    if !turn_active {
                        state.status = idle_status(&state);
                    }
                    dirty_state = true;
                }
                EngineCommand::Cancel => {
                    ptt_hold = None;
                    rt.tts_cancel.store(true, Ordering::Relaxed);
                    sentences.clear();
                    if turn_active {
                        let _ = rt.router.cancel();
                    }
                    if state.ptt_active {
                        rt.mic_ctrl.ptt_discard.store(true, Ordering::Relaxed);
                        state.ptt_active = false;
                        rt.mic_ctrl.ptt_active.store(false, Ordering::Relaxed);
                    }
                    state.status = idle_status(&state);
                    dirty_state = true;
                }
                EngineCommand::ReplyModal { option_id } => {
                    if let Some(m) = state.modal.take() {
                        let chosen_label = option_id
                            .as_deref()
                            .and_then(|id| {
                                m.request
                                    .options
                                    .iter()
                                    .find(|o| o.option_id == id)
                                    .map(|o| o.name.as_str())
                            })
                            .unwrap_or("cancelled");
                        let _ = rt.router.reply_modal(m.request.rpc_id, option_id.as_deref());
                        state.push_entry(Role::System, format!("Selected: {chosen_label}"));
                        emit_entry(&mut out, &state, state.entries.len() - 1);
                        emit_modal(&mut out, &state);
                        dirty_state = true;
                    }
                }
            },
            AppEvent::MicRms(rms) => {
                state.rms = rms;
                let now = Instant::now();
                let changed_enough = (rms - last_rms_val).abs() > 0.002 || (rms == 0.0 && last_rms_val > 0.0);
                if changed_enough && now.duration_since(last_rms_emit) >= Duration::from_millis(40) {
                    last_rms_emit = now;
                    last_rms_val = rms;
                    emit_json(&mut out, &UiEvent::Rms { level: rms });
                }
            }
            AppEvent::VadSpeechStart => {
                if !turn_active {
                    state.status = AgentStatus::HearingSpeech;
                    dirty_state = true;
                }
            }
            AppEvent::VadSpeechEnd => {
                if !turn_active {
                    state.status = AgentStatus::Transcribing;
                    dirty_state = true;
                }
            }
            AppEvent::Transcribed(text) => {
                state.notice = None;
                if turn_active {
                    state.push_entry(
                        Role::System,
                        format!("Skipped while agent busy: {text}"),
                    );
                    emit_entry(&mut out, &state, state.entries.len() - 1);
                } else {
                    submit_prompt(
                        &text,
                        &rt.router,
                        &mut state,
                        &mut sentences,
                        &rt.tts_cancel,
                        &mut turn_active,
                    );
                    emit_entry(&mut out, &state, state.entries.len() - 1);
                    emit_json(
                        &mut out,
                        &UiEvent::Caption {
                            role: "user",
                            text: clean_caption_snippet(&text, 150, false),
                            streaming: false,
                        },
                    );
                }
                dirty_state = true;
            }
            AppEvent::SttEmpty => {
                if !turn_active {
                    state.status = idle_status(&state);
                    dirty_state = true;
                }
            }
            AppEvent::SttError(e) => {
                state.notice = Some(format!("STT error: {e}"));
                if !turn_active {
                    state.status = idle_status(&state);
                }
                dirty_state = true;
            }
            AppEvent::TtsStarted => {
                state.status = AgentStatus::Speaking;
                dirty_state = true;
            }
            AppEvent::TtsFinished => {
                if !turn_active {
                    state.status = idle_status(&state);
                    dirty_state = true;
                }
            }
            AppEvent::TtsError(e) => {
                state.notice = Some(format!("TTS error: {e}"));
                dirty_state = true;
            }
            AppEvent::Backend(source, acp_ev) => match acp_ev {
                AcpEvent::Ready {
                    session_id,
                    model_label,
                } => {
                    if let Some(m) = model_label {
                        rt.router.record_model(source, m.clone());
                        if source == state.router {
                            state.model_label = m;
                        }
                    }
                    if source == state.router {
                        state.notice = None;
                        state.status = idle_status(&state);
                    }
                    state.push_entry(
                        Role::System,
                        format!("Connected to {} (session {session_id})", source.label()),
                    );
                    emit_entry(&mut out, &state, state.entries.len() - 1);
                    dirty_state = true;
                }
                AcpEvent::ConfigUpdate(cfg) => {
                    if source == state.router {
                        if !cfg.model_label.is_empty() {
                            state.model_label = cfg.model_label.clone();
                        }
                        state.thinking_label = cfg.thinking_label.clone();
                        if pending_config_toast {
                            pending_config_toast = false;
                            state.notice = Some(if cfg.thinking_label.is_empty() {
                                format!("[{}] {}", source.label(), state.model_label)
                            } else {
                                format!(
                                    "[{}] {} · Thinking: {}",
                                    source.label(),
                                    state.model_label,
                                    cfg.thinking_label
                                )
                            });
                        }
                        emit_config(&mut out, &cfg);
                        dirty_state = true;
                    }
                    rt.router.record_config(source, cfg);
                }
                AcpEvent::SessionsList(list) => {
                    rt.router.record_sessions(source, list);
                    if source == state.router {
                        state.session_title = rt.router.active_session_title().to_string();
                        emit_sessions(&mut out, &rt.router);
                        dirty_state = true;
                    }
                }
                AcpEvent::SessionSwitched { session_id, title } => {
                    let resolved =
                        rt.router.record_session_switched(source, session_id, title);
                    if source == state.router {
                        rt.tts_cancel.store(true, Ordering::Relaxed);
                        sentences.clear();
                        turn_active = false;
                        active_tools.clear();
                        state.entries.clear();
                        state.streaming_assistant = None;
                        state.tokens_used = 0;
                        state.session_title = resolved;
                        state.notice = None;
                        state.status = idle_status(&state);
                        emit_json(&mut out, &UiEvent::TranscriptReset);
                        emit_sessions(&mut out, &rt.router);
                        dirty_state = true;
                    }
                }
                AcpEvent::HistoryMessage {
                    role,
                    text,
                    merge_prev,
                } => {
                    if source == state.router {
                        let mapped = match role {
                            HistoryRole::User => Role::User,
                            HistoryRole::Assistant => Role::Assistant,
                        };
                        let idx = state.push_history(mapped, text, merge_prev);
                        emit_entry(&mut out, &state, idx);
                        if let Some(entry) = state.entries.get(idx) {
                            emit_json(
                                &mut out,
                                &UiEvent::Caption {
                                    role: role_slug(entry.role),
                                    text: clean_caption_snippet(&entry.text, 165, false),
                                    streaming: false,
                                },
                            );
                        }
                    }
                }
                AcpEvent::TextDelta(delta) => {
                    if source == state.router {
                        state.append_assistant_delta(&delta);
                        if let Some(idx) = state.streaming_assistant {
                            emit_entry(&mut out, &state, idx);
                            if let Some(entry) = state.entries.get(idx) {
                                emit_json(
                                    &mut out,
                                    &UiEvent::Caption {
                                        role: "assistant",
                                        text: clean_caption_snippet(&entry.text, 165, true),
                                        streaming: true,
                                    },
                                );
                            }
                        }
                        if active_tools.is_empty() {
                            for sentence in sentences.push_delta(&delta) {
                                let _ = rt.tts_tx.send(TtsCommand::Speak(sentence));
                            }
                        }
                    }
                }
                AcpEvent::Thinking => {
                    if source == state.router && !rt.mic_ctrl.is_speaking.load(Ordering::Relaxed) {
                        state.status = AgentStatus::Thinking;
                        dirty_state = true;
                    }
                }
                AcpEvent::ToolCall { id, title, status } => {
                    if source == state.router {
                        let is_done = matches!(
                            status.as_str(),
                            "completed" | "done" | "failed" | "error" | "cancelled"
                        );
                        if !id.is_empty() {
                            active_tools.retain(|(existing_id, _)| existing_id != &id);
                            if !is_done {
                                sentences.clear();
                                active_tools.push((id.clone(), title.clone()));
                            }
                        }
                        let prev_len = state.entries.len();
                        state.upsert_tool_call(id.clone(), title, status);
                        // Find updated tool entry index (often last or near-last).
                        let updated_idx = if state.entries.len() > prev_len {
                            state.entries.len() - 1
                        } else {
                            state
                                .entries
                                .iter()
                                .rposition(|e| {
                                    e.role == Role::Tool && e.tool_id.as_deref() == Some(id.as_str())
                                })
                                .unwrap_or_else(|| state.entries.len().saturating_sub(1))
                        };
                        emit_entry(&mut out, &state, updated_idx);
                        dirty_state = true;
                    }
                }
                AcpEvent::Usage { used, size } => {
                    rt.router.record_usage(source, used, size);
                    if source == state.router {
                        state.tokens_used = used;
                        state.tokens_limit = size;
                        dirty_state = true;
                    }
                }
                AcpEvent::Title(title) => {
                    rt.router.record_session_title(source, title.clone());
                    if source == state.router {
                        state.session_title = title;
                        emit_sessions(&mut out, &rt.router);
                        dirty_state = true;
                    }
                }
                AcpEvent::PermissionRequest(req) => {
                    if source == state.router {
                        let spoken = format!("Selection requested: {}", req.title);
                        let _ = rt.tts_tx.send(TtsCommand::Speak(spoken));
                        state.modal = Some(ModalState {
                            request: req,
                            selected: 0,
                        });
                        emit_modal(&mut out, &state);
                        dirty_state = true;
                    }
                }
                AcpEvent::TurnComplete { stop_reason, error } => {
                    if source == state.router {
                        let finalized_idx = state.streaming_assistant;
                        turn_active = false;
                        active_tools.clear();
                        state.streaming_assistant = None;
                        if let Some(idx) = finalized_idx {
                            emit_entry(&mut out, &state, idx);
                            if let Some(entry) = state.entries.get(idx) {
                                emit_json(
                                    &mut out,
                                    &UiEvent::Caption {
                                        role: "assistant",
                                        text: clean_caption_snippet(&entry.text, 165, false),
                                        streaming: false,
                                    },
                                );
                            }
                        }
                        for tail in sentences.flush() {
                            let _ = rt.tts_tx.send(TtsCommand::Speak(tail));
                        }
                        if let Some(err) = error {
                            state.push_entry(Role::System, format!("Error: {err}"));
                            emit_entry(&mut out, &state, state.entries.len() - 1);
                        } else if stop_reason == "cancelled" {
                            state.push_entry(Role::System, "Turn cancelled.");
                            emit_entry(&mut out, &state, state.entries.len() - 1);
                        }
                        if !rt.mic_ctrl.is_speaking.load(Ordering::Relaxed) {
                            state.status = idle_status(&state);
                        }
                        dirty_state = true;
                    }
                }
                AcpEvent::Error(e) => {
                    state.notice = Some(format!("[{}] {e}", source.label()));
                    dirty_state = true;
                }
                AcpEvent::Disconnected => {
                    state.push_entry(
                        Role::System,
                        format!("{} backend disconnected.", source.label()),
                    );
                    emit_entry(&mut out, &state, state.entries.len() - 1);
                    if source == state.router {
                        turn_active = false;
                        state.status = AgentStatus::Muted;
                    }
                    dirty_state = true;
                }
            },
        }

        if dirty_state {
            let tool_label = active_tools.last().map(|(_, t)| t.as_str()).unwrap_or("");
            emit_state(&mut out, &state, rt.router.active_config(), tool_label);
        }
    }

    rt.shutdown();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::clean_caption_snippet;

    #[test]
    fn caption_strips_fences_and_links() {
        let md = "Updated [main.rs](file:///home/rakki/main.rs#L10).\n```rust\nfn demo() {}\n```\nAll set!";
        let got = clean_caption_snippet(md, 120, false);
        assert_eq!(got, "Updated main.rs. [code in drawer ▲] All set!");
    }

    #[test]
    fn caption_tail_truncates_cleanly() {
        let text = "alpha beta gamma delta epsilon zeta eta theta iota kappa";
        let got = clean_caption_snippet(text, 20, true);
        assert!(got.starts_with('…'));
        assert!(got.ends_with("iota kappa"));
    }
}

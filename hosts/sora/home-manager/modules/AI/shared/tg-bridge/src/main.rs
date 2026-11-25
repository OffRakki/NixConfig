mod backend;
mod commands;
mod media;
mod sessions;
mod state;
mod telegram;

use anyhow::{Context, Result, anyhow};
use backend::{RunnerConfig, run_prompt};
use clap::{Args, Parser, Subcommand};
use commands::{Command, format_status, handle_backend, handle_cd, help_text, parse_command};
use media::{
    Attachment, build_media_prompt, download_attachment, extract_attachment, transcribe_audio,
};
use sessions::{SessionInfo, list_recent_sessions};
use state::{Backend, BridgeState};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use telegram::{CallbackQuery, InlineKeyboardButton, InlineKeyboardMarkup, TelegramClient};
use tokio::sync::{Mutex, oneshot};

#[derive(Parser)]
#[command(
    name = "tg-bridge",
    about = "Long-polling Telegram bridge and notifier for agy and pi"
)]
struct Cli {
    #[command(flatten)]
    auth: AuthArgs,

    #[command(subcommand)]
    command: Subcommands,
}

#[derive(Args)]
struct AuthArgs {
    /// Path to file containing the Telegram bot token
    #[arg(long, env = "TG_BOT_TOKEN_FILE")]
    token_file: Option<PathBuf>,

    /// Telegram bot token (prefer --token-file in production)
    #[arg(long, env = "TG_BOT_TOKEN")]
    token: Option<String>,

    /// Path to file containing the allowlisted numeric Telegram user/chat ID
    #[arg(long, env = "TG_CHAT_ID_FILE")]
    chat_id_file: Option<PathBuf>,

    /// Allowlisted numeric Telegram user/chat ID
    #[arg(long, env = "TG_CHAT_ID")]
    chat_id: Option<i64>,
}

#[derive(Subcommand)]
enum Subcommands {
    /// Run the long-polling daemon
    Serve {
        /// Persistent state file path
        #[arg(long, env = "TG_BRIDGE_STATE_FILE")]
        state_file: Option<PathBuf>,

        /// Path or command name for agy
        #[arg(long, env = "TG_BRIDGE_AGY_BIN", default_value = "agy")]
        agy_bin: String,

        /// Path or command name for pi
        #[arg(long, env = "TG_BRIDGE_PI_BIN", default_value = "pi")]
        pi_bin: String,
    },
    /// Send a notification message to the allowlisted chat
    Send {
        /// Send silently without notification sound
        #[arg(long)]
        silent: bool,

        /// Message text (reads stdin if omitted or "-")
        message: Vec<String>,
    },
}

struct ActiveTask {
    cancel_tx: Option<oneshot::Sender<()>>,
}

struct AppContext {
    tg: TelegramClient,
    allowed_id: i64,
    state_path: PathBuf,
    state: Mutex<BridgeState>,
    active_task: Mutex<Option<ActiveTask>>,
    runner: RunnerConfig,
    started_at: Instant,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let token = load_token(&cli.auth)?;
    let chat_id = load_chat_id(&cli.auth)?;
    let tg = TelegramClient::new(token)?;

    match cli.command {
        Subcommands::Send { silent, message } => {
            let text = read_send_text(&message)?;
            tg.send_message(chat_id, &text, silent).await?;
            Ok(())
        }
        Subcommands::Serve {
            state_file,
            agy_bin,
            pi_bin,
        } => {
            let state_path = state_file.unwrap_or_else(default_state_path);
            let initial_state = BridgeState::load(&state_path)?;
            let ctx = Arc::new(AppContext {
                tg,
                allowed_id: chat_id,
                state_path,
                state: Mutex::new(initial_state),
                active_task: Mutex::new(None),
                runner: RunnerConfig { agy_bin, pi_bin },
                started_at: Instant::now(),
            });
            serve_loop(ctx).await
        }
    }
}

async fn serve_loop(ctx: Arc<AppContext>) -> Result<()> {
    eprintln!(
        "tg-bridge: listening via long polling (allowlisted id {})",
        ctx.allowed_id
    );
    let mut backoff_secs = 2u64;

    loop {
        let offset = {
            let st = ctx.state.lock().await;
            st.last_update_id.map(|id| id + 1)
        };

        let poll_res = tokio::select! {
            res = ctx.tg.get_updates(offset, 30) => res,
            _ = shutdown_signal() => {
                eprintln!("tg-bridge: shutdown signal received");
                break;
            }
        };

        match poll_res {
            Ok(updates) => {
                backoff_secs = 2;
                for update in updates {
                    {
                        let mut st = ctx.state.lock().await;
                        st.last_update_id = Some(update.update_id);
                        if let Err(e) = st.save(&ctx.state_path) {
                            eprintln!("tg-bridge: failed to persist update offset: {e}");
                        }
                    }

                    if let Some(cq) = update.callback_query {
                        handle_callback_query(Arc::clone(&ctx), cq).await;
                        continue;
                    }

                    let Some(msg) = update.message else {
                        continue;
                    };
                    let Some(ref from) = msg.from else {
                        continue;
                    };

                    // Strict allowlist: private DM with Lucky only. Drop everything else silently.
                    if from.id != ctx.allowed_id || msg.chat.id != ctx.allowed_id {
                        continue;
                    }

                    if let Some(text) = msg.text.as_deref().map(str::trim).filter(|s| !s.is_empty())
                    {
                        handle_message(Arc::clone(&ctx), text.to_string()).await;
                    } else if let Some(att) = extract_attachment(&msg) {
                        handle_media_message(Arc::clone(&ctx), att, msg.caption).await;
                    }
                }
            }
            Err(e) => {
                eprintln!("tg-bridge: poll error: {e}; retrying in {backoff_secs}s");
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
                    _ = shutdown_signal() => break,
                }
                backoff_secs = (backoff_secs * 2).min(30);
            }
        }
    }

    Ok(())
}

async fn handle_message(ctx: Arc<AppContext>, text: String) {
    if let Some(cmd) = parse_command(&text) {
        let reply = match cmd {
            Command::Help => help_text().to_string(),
            Command::Status => {
                let busy = ctx.active_task.lock().await.is_some();
                let st = ctx.state.lock().await;
                format_status(&st, busy, ctx.started_at.elapsed())
            }
            Command::Backend(arg) => {
                let mut st = ctx.state.lock().await;
                let (msg, changed) = handle_backend(&mut st, arg.as_deref());
                if changed && let Err(e) = st.save(&ctx.state_path) {
                    eprintln!("tg-bridge: failed to save state: {e}");
                }
                msg
            }
            Command::Resume(arg) => {
                handle_resume(Arc::clone(&ctx), arg.as_deref()).await;
                return;
            }
            Command::New => {
                let mut st = ctx.state.lock().await;
                st.reset_active_session();
                if let Err(e) = st.save(&ctx.state_path) {
                    eprintln!("tg-bridge: failed to save state: {e}");
                }
                format!("Started fresh {} session.", st.backend)
            }
            Command::Cd(arg) => {
                let mut st = ctx.state.lock().await;
                let (msg, changed) = handle_cd(&mut st, arg.as_deref());
                if changed && let Err(e) = st.save(&ctx.state_path) {
                    eprintln!("tg-bridge: failed to save state: {e}");
                }
                msg
            }
            Command::Cancel => {
                let mut active = ctx.active_task.lock().await;
                if let Some(task) = active.as_mut() {
                    if let Some(tx) = task.cancel_tx.take() {
                        let _ = tx.send(());
                        "Cancelling running task...".into()
                    } else {
                        "Cancellation already requested.".into()
                    }
                } else {
                    "No task is currently running.".into()
                }
            }
            Command::Unknown(other) => {
                format!("Unknown command {other}. Send /help for available commands.")
            }
        };

        if let Err(e) = ctx.tg.send_message(ctx.allowed_id, &reply, false).await {
            eprintln!("tg-bridge: failed to send command reply: {e}");
        }
        return;
    }

    spawn_prompt_task(ctx, text).await;
}

async fn handle_media_message(ctx: Arc<AppContext>, att: Attachment, caption: Option<String>) {
    let (cancel_tx, mut cancel_rx) = oneshot::channel();
    {
        let mut active = ctx.active_task.lock().await;
        if active.is_some() {
            let _ = ctx
                .tg
                .send_message(
                    ctx.allowed_id,
                    "Busy with a running task. Send /cancel to abort it first.",
                    false,
                )
                .await;
            return;
        }
        *active = Some(ActiveTask {
            cancel_tx: Some(cancel_tx),
        });
    }

    let (backend, session_id, workdir) = {
        let st = ctx.state.lock().await;
        (
            st.backend,
            st.active_session().map(str::to_string),
            st.workdir.clone(),
        )
    };

    tokio::spawn(async move {
        let typing_tg = ctx.tg.clone();
        let typing_chat = ctx.allowed_id;
        let typing_handle = tokio::spawn(async move {
            loop {
                let _ = typing_tg.send_typing(typing_chat).await;
                tokio::time::sleep(Duration::from_secs(4)).await;
            }
        });

        let state_dir = ctx
            .state_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();

        let prep = tokio::select! {
            _ = &mut cancel_rx => Err(anyhow!("Cancelled.")),
            res = async {
                let saved = download_attachment(&ctx.tg, &state_dir, &att).await?;
                let transcript = if att.transcribe {
                    let text = transcribe_audio(&saved, &state_dir, &ctx.tg, ctx.allowed_id).await?;
                    let _ = ctx
                        .tg
                        .send_message(ctx.allowed_id, &format!("🎤 \"{text}\""), true)
                        .await;
                    Some(text)
                } else {
                    None
                };
                Ok::<String, anyhow::Error>(build_media_prompt(
                    caption.as_deref(),
                    att.kind,
                    &saved,
                    att.mime_type.as_deref(),
                    transcript.as_deref(),
                ))
            } => res,
        };

        let result = match prep {
            Ok(prompt) => {
                run_prompt(
                    &ctx.runner,
                    backend,
                    session_id.as_deref(),
                    &workdir,
                    &prompt,
                    cancel_rx,
                )
                .await
            }
            Err(e) => Err(e),
        };

        typing_handle.abort();
        *ctx.active_task.lock().await = None;

        let reply = match result {
            Ok(outcome) => {
                if let Some(new_sid) = outcome.session_id {
                    let mut st = ctx.state.lock().await;
                    match backend {
                        Backend::Agy => st.agy_conversation_id = Some(new_sid),
                        Backend::Pi => st.pi_session_id = Some(new_sid),
                    }
                    if let Err(e) = st.save(&ctx.state_path) {
                        eprintln!("tg-bridge: failed to persist session id: {e}");
                    }
                }
                outcome.response
            }
            Err(e) => format!("Error ({backend}): {e}"),
        };

        if let Err(e) = ctx.tg.send_message(ctx.allowed_id, &reply, false).await {
            eprintln!("tg-bridge: failed to send media reply: {e}");
        }
    });
}

async fn spawn_prompt_task(ctx: Arc<AppContext>, text: String) {
    // Regular prompt: run in background task so /cancel and /status remain responsive.
    let (cancel_tx, cancel_rx) = oneshot::channel();
    {
        let mut active = ctx.active_task.lock().await;
        if active.is_some() {
            let _ = ctx
                .tg
                .send_message(
                    ctx.allowed_id,
                    "Busy with a running task. Send /cancel to abort it first.",
                    false,
                )
                .await;
            return;
        }
        *active = Some(ActiveTask {
            cancel_tx: Some(cancel_tx),
        });
    }

    let (backend, session_id, workdir) = {
        let st = ctx.state.lock().await;
        (
            st.backend,
            st.active_session().map(str::to_string),
            st.workdir.clone(),
        )
    };

    tokio::spawn(async move {
        let typing_tg = ctx.tg.clone();
        let typing_chat = ctx.allowed_id;
        let typing_handle = tokio::spawn(async move {
            loop {
                let _ = typing_tg.send_typing(typing_chat).await;
                tokio::time::sleep(Duration::from_secs(4)).await;
            }
        });

        let result = run_prompt(
            &ctx.runner,
            backend,
            session_id.as_deref(),
            &workdir,
            &text,
            cancel_rx,
        )
        .await;

        typing_handle.abort();
        *ctx.active_task.lock().await = None;

        let reply = match result {
            Ok(outcome) => {
                if let Some(new_sid) = outcome.session_id {
                    let mut st = ctx.state.lock().await;
                    match backend {
                        Backend::Agy => st.agy_conversation_id = Some(new_sid),
                        Backend::Pi => st.pi_session_id = Some(new_sid),
                    }
                    if let Err(e) = st.save(&ctx.state_path) {
                        eprintln!("tg-bridge: failed to persist session id: {e}");
                    }
                }
                outcome.response
            }
            Err(e) => format!("Error ({backend}): {e}"),
        };

        if let Err(e) = ctx.tg.send_message(ctx.allowed_id, &reply, false).await {
            eprintln!("tg-bridge: failed to send reply: {e}");
        }
    });
}

async fn handle_resume(ctx: Arc<AppContext>, arg: Option<&str>) {
    let (backend, active_id) = {
        let st = ctx.state.lock().await;
        (st.backend, st.active_session().map(str::to_string))
    };

    let sessions = list_recent_sessions(backend, 8);

    if let Some(query) = arg {
        let chosen = if let Ok(idx) = query.parse::<usize>() {
            idx.checked_sub(1).and_then(|i| sessions.get(i))
        } else {
            sessions.iter().find(|s| s.id.starts_with(query))
        };

        let reply = match chosen {
            Some(info) => apply_session_selection(&ctx, info).await,
            None => {
                // Allow resuming an arbitrary full ID even if older than the top 8.
                if query.len() >= 8 && query.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                {
                    let manual = SessionInfo {
                        id: query.to_string(),
                        backend,
                        workdir: None,
                        preview: String::new(),
                        sort_ts: 0,
                    };
                    apply_session_selection(&ctx, &manual).await
                } else {
                    format!(
                        "No recent {backend} session matched '{query}'. Send /resume to list recent sessions."
                    )
                }
            }
        };
        if let Err(e) = ctx.tg.send_message(ctx.allowed_id, &reply, false).await {
            eprintln!("tg-bridge: failed to send /resume reply: {e}");
        }
        return;
    }

    if sessions.is_empty() {
        let _ = ctx
            .tg
            .send_message(
                ctx.allowed_id,
                &format!("No recent {backend} sessions found."),
                false,
            )
            .await;
        return;
    }

    let mut lines = vec![format!(
        "Recent {backend} sessions (tap a button or send /resume <# or id>):"
    )];
    let mut buttons: Vec<InlineKeyboardButton> = Vec::new();
    for (idx, info) in sessions.iter().enumerate() {
        let n = idx + 1;
        let marker = if active_id.as_deref() == Some(info.id.as_str()) {
            " *"
        } else {
            ""
        };
        lines.push(format!(
            "{n}.{marker} [{}] {} ({})",
            info.workspace_label(),
            info.preview,
            info.short_id()
        ));
        buttons.push(InlineKeyboardButton {
            text: format!("{n}{marker}"),
            callback_data: format!("resume:{backend}:{}", info.id),
        });
    }

    let mut rows: Vec<Vec<InlineKeyboardButton>> = buttons.chunks(4).map(|c| c.to_vec()).collect();
    rows.push(vec![InlineKeyboardButton {
        text: "New session".into(),
        callback_data: format!("resume:{backend}:new"),
    }]);

    let keyboard = InlineKeyboardMarkup {
        inline_keyboard: rows,
    };
    if let Err(e) = ctx
        .tg
        .send_message_with_keyboard(ctx.allowed_id, &lines.join("\n"), &keyboard)
        .await
    {
        eprintln!("tg-bridge: failed to send /resume keyboard: {e}");
    }
}

async fn handle_callback_query(ctx: Arc<AppContext>, cq: CallbackQuery) {
    // Strict allowlist check on both sender and chat.
    if cq.from.id != ctx.allowed_id {
        return;
    }
    if let Some(msg) = &cq.message
        && msg.chat.id != ctx.allowed_id
    {
        return;
    }

    let Some(data) = cq.data.as_deref() else {
        let _ = ctx.tg.answer_callback_query(&cq.id, None).await;
        return;
    };

    let Some(rest) = data.strip_prefix("resume:") else {
        let _ = ctx.tg.answer_callback_query(&cq.id, None).await;
        return;
    };

    let mut parts = rest.splitn(2, ':');
    let Some(backend) = parts.next().and_then(Backend::parse) else {
        let _ = ctx
            .tg
            .answer_callback_query(&cq.id, Some("Invalid backend"))
            .await;
        return;
    };
    let Some(target) = parts.next() else {
        let _ = ctx.tg.answer_callback_query(&cq.id, None).await;
        return;
    };

    let reply = if target == "new" {
        let mut st = ctx.state.lock().await;
        st.backend = backend;
        st.reset_active_session();
        if let Err(e) = st.save(&ctx.state_path) {
            eprintln!("tg-bridge: failed to save state: {e}");
        }
        format!("Started fresh {backend} session.")
    } else {
        let found = list_recent_sessions(backend, 20)
            .into_iter()
            .find(|s| s.id == target)
            .unwrap_or(SessionInfo {
                id: target.to_string(),
                backend,
                workdir: None,
                preview: String::new(),
                sort_ts: 0,
            });
        apply_session_selection(&ctx, &found).await
    };

    let _ = ctx.tg.answer_callback_query(&cq.id, Some("Switched")).await;
    if let Err(e) = ctx.tg.send_message(ctx.allowed_id, &reply, false).await {
        eprintln!("tg-bridge: failed to send callback confirmation: {e}");
    }
}

async fn apply_session_selection(ctx: &AppContext, info: &SessionInfo) -> String {
    let mut st = ctx.state.lock().await;
    st.backend = info.backend;
    match info.backend {
        Backend::Agy => st.agy_conversation_id = Some(info.id.clone()),
        Backend::Pi => st.pi_session_id = Some(info.id.clone()),
    }
    if let Some(dir) = &info.workdir
        && dir.is_dir()
    {
        st.workdir = dir.clone();
    }
    if let Err(e) = st.save(&ctx.state_path) {
        eprintln!("tg-bridge: failed to save state: {e}");
    }
    format!(
        "Resumed {} session {}\nWorkdir: {}",
        info.backend,
        info.short_id(),
        st.workdir.display()
    )
}

fn load_token(auth: &AuthArgs) -> Result<String> {
    if let Some(path) = &auth.token_file {
        return read_trimmed_secret(path, "bot token");
    }
    if let Some(token) = &auth.token {
        let t = token.trim();
        if !t.is_empty() {
            return Ok(t.to_string());
        }
    }
    Err(anyhow!(
        "missing Telegram bot token (set --token-file / TG_BOT_TOKEN_FILE or --token / TG_BOT_TOKEN)"
    ))
}

fn load_chat_id(auth: &AuthArgs) -> Result<i64> {
    if let Some(path) = &auth.chat_id_file {
        let raw = read_trimmed_secret(path, "chat ID")?;
        return raw
            .parse::<i64>()
            .with_context(|| format!("invalid numeric chat ID in {}", path.display()));
    }
    if let Some(id) = auth.chat_id {
        return Ok(id);
    }
    Err(anyhow!(
        "missing Telegram chat ID (set --chat-id-file / TG_CHAT_ID_FILE or --chat-id / TG_CHAT_ID)"
    ))
}

fn read_trimmed_secret(path: &Path, label: &str) -> Result<String> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("failed to read {label} from {}", path.display()))?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(anyhow!("{label} file {} is empty", path.display()));
    }
    Ok(trimmed.to_string())
}

fn read_send_text(args: &[String]) -> Result<String> {
    if args.is_empty() || (args.len() == 1 && args[0] == "-") {
        let mut buf = String::new();
        std::io::stdin()
            .read_to_string(&mut buf)
            .context("failed to read message from stdin")?;
        Ok(buf)
    } else {
        Ok(args.join(" "))
    }
}

fn default_state_path() -> PathBuf {
    if let Some(state_home) = std::env::var_os("XDG_STATE_HOME") {
        return PathBuf::from(state_home).join("tg-bridge/state.json");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join(".local/state/tg-bridge/state.json");
    }
    PathBuf::from("/tmp/tg-bridge-state.json")
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}

mod backend;
mod commands;
mod format;
mod media;
mod sessions;
mod state;
mod telegram;

use anyhow::{Context, Result, anyhow};
use backend::{LiveProgress, RunnerConfig, run_prompt};
use clap::{Args, Parser, Subcommand};
use commands::{
    Command, format_status, handle_backend, handle_cd, handle_thinking, handle_trace, help_text,
    parse_command,
};
use media::{
    Attachment, build_media_prompt, download_attachment, extract_attachment, transcribe_audio,
};
use sessions::{
    SessionInfo, get_recent_messages, list_favorite_sessions, list_recent_sessions, search_sessions,
};
use state::{Backend, BridgeState};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use telegram::{CallbackQuery, InlineKeyboardButton, InlineKeyboardMarkup, TelegramClient};
use tokio::sync::{Mutex, oneshot, watch};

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

struct PendingInput {
    prompt_chunk: String,
    media_group_id: Option<String>,
}

struct AppContext {
    tg: TelegramClient,
    allowed_id: i64,
    state_path: PathBuf,
    state: Mutex<BridgeState>,
    active_task: Mutex<Option<ActiveTask>>,
    pending_inputs: Mutex<Vec<PendingInput>>,
    debounce_gen: Mutex<u64>,
    resume_query: Mutex<Option<String>>,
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
            tg.send_markdown(chat_id, &text, silent).await?;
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
                pending_inputs: Mutex::new(Vec::new()),
                debounce_gen: Mutex::new(0),
                resume_query: Mutex::new(None),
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
    if let Err(e) = ctx
        .tg
        .set_my_commands(&[
            ("resume", "Browse Agy/Pi/Favs sessions or search"),
            ("fav", "Star or unstar the active session"),
            (
                "thinking",
                "Set reasoning effort (default|low|medium|high|max)",
            ),
            ("trace", "Toggle collapsible thinking trace (on|off)"),
            ("status", "Show backend, session, workdir, and state"),
            ("backend", "Switch between agy and pi"),
            ("new", "Start a fresh session"),
            ("cd", "Change working directory"),
            ("cancel", "Abort running task and clear queue"),
            ("help", "Show available commands"),
        ])
        .await
    {
        eprintln!("tg-bridge: setMyCommands warning: {e}");
    }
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
                        handle_media_message(
                            Arc::clone(&ctx),
                            att,
                            msg.caption,
                            msg.media_group_id,
                        )
                        .await;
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
            Command::Thinking(arg) => {
                let mut st = ctx.state.lock().await;
                let (msg, changed) = handle_thinking(&mut st, arg.as_deref());
                if changed && let Err(e) = st.save(&ctx.state_path) {
                    eprintln!("tg-bridge: failed to save state: {e}");
                }
                msg
            }
            Command::Trace(arg) => {
                let mut st = ctx.state.lock().await;
                let (msg, changed) = handle_trace(&mut st, arg.as_deref());
                if changed && let Err(e) = st.save(&ctx.state_path) {
                    eprintln!("tg-bridge: failed to save state: {e}");
                }
                msg
            }
            Command::Resume(arg) => {
                handle_resume(Arc::clone(&ctx), arg.as_deref()).await;
                return;
            }
            Command::Fav => {
                let mut st = ctx.state.lock().await;
                let backend = st.backend;
                match st.active_session().map(str::to_string) {
                    Some(id) => {
                        let starred = st.toggle_favorite(backend, &id);
                        if let Err(e) = st.save(&ctx.state_path) {
                            eprintln!("tg-bridge: failed to save state: {e}");
                        }
                        let short = id.get(..8).unwrap_or(&id);
                        if starred {
                            format!("★ Favorited {backend} session {short}.")
                        } else {
                            format!("☆ Removed {backend} session {short} from favorites.")
                        }
                    }
                    None => format!(
                        "No active {backend} session yet. Send a prompt or /resume one first."
                    ),
                }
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
                let cleared = {
                    let mut q = ctx.pending_inputs.lock().await;
                    let n = q.len();
                    q.clear();
                    n
                };
                // Invalidate any in-flight debounce timer.
                *ctx.debounce_gen.lock().await += 1;

                if let Some(task) = active.as_mut() {
                    if let Some(tx) = task.cancel_tx.take() {
                        let _ = tx.send(());
                        if cleared > 0 {
                            format!("Cancelling running task and cleared {cleared} queued item(s).")
                        } else {
                            "Cancelling running task...".into()
                        }
                    } else {
                        "Cancellation already requested.".into()
                    }
                } else if cleared > 0 {
                    format!("Cleared {cleared} pending queued item(s).")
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

    enqueue_input(ctx, text, None, DEBOUNCE_DELAY).await;
}

const DEBOUNCE_DELAY: Duration = Duration::from_millis(10_000);

async fn handle_media_message(
    ctx: Arc<AppContext>,
    att: Attachment,
    caption: Option<String>,
    media_group_id: Option<String>,
) {
    // Download & transcribe in a background task so the polling loop keeps receiving
    // remaining album items, follow-up voice notes, or /cancel without blocking.
    tokio::spawn(async move {
        let state_dir = ctx
            .state_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();

        let _ = ctx.tg.send_typing(ctx.allowed_id).await;

        let saved = match download_attachment(&ctx.tg, &state_dir, &att).await {
            Ok(path) => path,
            Err(e) => {
                let _ = ctx
                    .tg
                    .send_message(ctx.allowed_id, &format!("Media error: {e}"), false)
                    .await;
                return;
            }
        };

        let transcript = if att.transcribe {
            match transcribe_audio(&saved, &state_dir, &ctx.tg, ctx.allowed_id).await {
                Ok(text) => {
                    let _ = ctx
                        .tg
                        .send_message(ctx.allowed_id, &format!("🎤 \"{text}\""), true)
                        .await;
                    Some(text)
                }
                Err(e) => {
                    let _ = ctx
                        .tg
                        .send_message(ctx.allowed_id, &format!("Transcription error: {e}"), false)
                        .await;
                    return;
                }
            }
        } else {
            None
        };

        let chunk = build_media_prompt(
            caption.as_deref(),
            att.kind,
            &saved,
            att.mime_type.as_deref(),
            transcript.as_deref(),
            att.extra_note.as_deref(),
        );
        enqueue_input(ctx, chunk, media_group_id, DEBOUNCE_DELAY).await;
    });
}

async fn enqueue_input(
    ctx: Arc<AppContext>,
    prompt_chunk: String,
    media_group_id: Option<String>,
    debounce_delay: Duration,
) {
    let (is_busy, queued_len, same_album) = {
        let active = ctx.active_task.lock().await;
        let mut q = ctx.pending_inputs.lock().await;
        let same_album = media_group_id.is_some()
            && q.last().and_then(|last| last.media_group_id.as_deref())
                == media_group_id.as_deref();
        q.push(PendingInput {
            prompt_chunk,
            media_group_id,
        });
        (active.is_some(), q.len(), same_album)
    };

    if is_busy {
        if !same_album {
            let _ = ctx
                .tg
                .send_message(
                    ctx.allowed_id,
                    &format!("Queued ({queued_len} pending)."),
                    true,
                )
                .await;
        }
        return;
    }

    let my_gen = {
        let mut gen_guard = ctx.debounce_gen.lock().await;
        *gen_guard += 1;
        *gen_guard
    };

    let ctx_clone = Arc::clone(&ctx);
    tokio::spawn(async move {
        tokio::time::sleep(debounce_delay).await;
        if *ctx_clone.debounce_gen.lock().await != my_gen {
            return;
        }
        flush_pending_if_idle(ctx_clone).await;
    });
}

fn combine_pending_inputs(items: &[PendingInput]) -> String {
    if items.len() == 1 {
        return items[0].prompt_chunk.clone();
    }
    items
        .iter()
        .map(|i| i.prompt_chunk.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n---\n\n")
}

async fn flush_pending_if_idle(ctx: Arc<AppContext>) {
    let (cancel_rx, initial_prompt) = {
        let mut active = ctx.active_task.lock().await;
        if active.is_some() {
            return;
        }
        let mut q = ctx.pending_inputs.lock().await;
        if q.is_empty() {
            return;
        }
        let batch = std::mem::take(&mut *q);
        let (cancel_tx, cancel_rx) = oneshot::channel();
        *active = Some(ActiveTask {
            cancel_tx: Some(cancel_tx),
        });
        (cancel_rx, combine_pending_inputs(&batch))
    };

    tokio::spawn(async move {
        let mut current_prompt = initial_prompt;
        let mut current_cancel_rx = cancel_rx;

        loop {
            let (backend, session_id, thinking_level, show_thinking, workdir) = {
                let st = ctx.state.lock().await;
                (
                    st.backend,
                    st.active_session().map(str::to_string),
                    st.thinking_level.clone(),
                    st.show_thinking,
                    st.workdir.clone(),
                )
            };

            let typing_tg = ctx.tg.clone();
            let typing_chat = ctx.allowed_id;
            let typing_handle = tokio::spawn(async move {
                loop {
                    let _ = typing_tg.send_typing(typing_chat).await;
                    tokio::time::sleep(Duration::from_secs(4)).await;
                }
            });

            // Live expandable thinking box updater (throttled to ~2.5s for Telegram edit limits).
            let (progress_tx, live_handle) = if show_thinking {
                let (tx, mut rx) = watch::channel(LiveProgress::default());
                let live_tg = ctx.tg.clone();
                let live_chat = ctx.allowed_id;
                let handle = tokio::spawn(async move {
                    let mut live_msg_id: Option<i64> = None;
                    let mut last_rendered = String::new();
                    let mut last_edit = Instant::now() - Duration::from_secs(10);

                    loop {
                        // Wait for an update or 1.5s initial tick to show "Thinking…".
                        let wait_res = if live_msg_id.is_none() {
                            tokio::time::timeout(Duration::from_millis(1500), rx.changed()).await
                        } else {
                            Ok(rx.changed().await)
                        };

                        // Sender dropped (turn finished).
                        if let Ok(Err(_)) = wait_res {
                            break;
                        }

                        // Respect Telegram editMessageText rate limits (~2.5s between edits).
                        let elapsed = last_edit.elapsed();
                        if live_msg_id.is_some() && elapsed < Duration::from_millis(2500) {
                            tokio::select! {
                                _ = tokio::time::sleep(Duration::from_millis(2500) - elapsed) => {}
                                changed = rx.changed() => {
                                    if changed.is_err() {
                                        break;
                                    }
                                    continue;
                                }
                            }
                        }

                        let snapshot = rx.borrow().clone();
                        let html = format::format_live_thinking_blockquote(
                            &snapshot.thinking,
                            snapshot.status.as_deref(),
                        );
                        if html == last_rendered {
                            continue;
                        }

                        if let Some(id) = live_msg_id {
                            if live_tg
                                .edit_html_message(live_chat, id, &html)
                                .await
                                .is_ok()
                            {
                                last_rendered = html;
                                last_edit = Instant::now();
                            }
                        } else if let Ok(Some(id)) =
                            live_tg.send_html_returning_id(live_chat, &html, true).await
                        {
                            live_msg_id = Some(id);
                            last_rendered = html;
                            last_edit = Instant::now();
                        }
                    }

                    live_msg_id
                });
                (Some(tx), Some(handle))
            } else {
                (None, None)
            };

            let result = run_prompt(
                &ctx.runner,
                backend,
                session_id.as_deref(),
                thinking_level.as_deref(),
                &workdir,
                &current_prompt,
                progress_tx,
                current_cancel_rx,
            )
            .await;

            typing_handle.abort();
            let live_msg_id = match live_handle {
                Some(h) => h.await.ok().flatten(),
                None => None,
            };

            let (reply, thinking) = match result {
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
                    let trace = if show_thinking {
                        outcome.thinking
                    } else {
                        None
                    };
                    (outcome.response, trace)
                }
                Err(e) => (format!("Error ({backend}): {e}"), None),
            };

            if let Err(e) = ctx
                .tg
                .finish_reply_with_thinking(
                    ctx.allowed_id,
                    live_msg_id,
                    thinking.as_deref(),
                    &reply,
                    false,
                )
                .await
            {
                eprintln!("tg-bridge: failed to send reply: {e}");
            }

            // Atomically check if anything was queued while this turn ran.
            let next_turn = {
                let mut active = ctx.active_task.lock().await;
                let mut q = ctx.pending_inputs.lock().await;
                if q.is_empty() {
                    *active = None;
                    None
                } else {
                    let batch = std::mem::take(&mut *q);
                    let (next_tx, next_rx) = oneshot::channel();
                    *active = Some(ActiveTask {
                        cancel_tx: Some(next_tx),
                    });
                    Some((combine_pending_inputs(&batch), next_rx))
                }
            };

            match next_turn {
                Some((prompt, rx)) => {
                    current_prompt = prompt;
                    current_cancel_rx = rx;
                }
                None => break,
            }
        }
    });
}

const RESUME_PAGE_SIZE: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResumeTab {
    Agy,
    Pi,
    Fav,
}

impl ResumeTab {
    fn from_backend(b: Backend) -> Self {
        match b {
            Backend::Agy => Self::Agy,
            Backend::Pi => Self::Pi,
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "agy" => Some(Self::Agy),
            "pi" => Some(Self::Pi),
            "fav" => Some(Self::Fav),
            _ => None,
        }
    }

    fn code(self) -> &'static str {
        match self {
            Self::Agy => "agy",
            Self::Pi => "pi",
            Self::Fav => "fav",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Agy => "Agy",
            Self::Pi => "Pi",
            Self::Fav => "★ Favs",
        }
    }
}

async fn handle_resume(ctx: Arc<AppContext>, arg: Option<&str>) {
    let backend = { ctx.state.lock().await.backend };

    if let Some(raw_arg) = arg {
        let trimmed = raw_arg.trim();

        // Explicit tab shortcuts: `/resume agy`, `/resume pi`, `/resume fav`
        if let Some(tab) = ResumeTab::parse(&trimmed.to_ascii_lowercase()) {
            *ctx.resume_query.lock().await = None;
            let (text, keyboard) = render_resume_view(&ctx, tab, 0).await;
            if let Err(e) = ctx
                .tg
                .send_message_with_keyboard(ctx.allowed_id, &text, &keyboard)
                .await
            {
                eprintln!("tg-bridge: failed to send /resume tab: {e}");
            }
            return;
        }

        // Direct numeric pick from active backend's recent list
        if let Ok(idx) = trimmed.parse::<usize>() {
            let sessions = list_recent_sessions(backend, 20);
            let reply = match idx.checked_sub(1).and_then(|i| sessions.get(i)) {
                Some(info) => apply_session_selection(&ctx, info).await,
                None => format!("No {backend} session #{idx}. Send /resume to browse sessions."),
            };
            if let Err(e) = ctx.tg.send_markdown(ctx.allowed_id, &reply, false).await {
                eprintln!("tg-bridge: failed to send /resume reply: {e}");
            }
            return;
        }

        // Explicit search prefix (`/resume search <q>` or `/resume ? <q>`)
        let explicit_search = trimmed
            .strip_prefix("search ")
            .or_else(|| trimmed.strip_prefix("? "))
            .map(str::trim)
            .filter(|s| !s.is_empty());

        // Direct ID prefix pick if not an explicit search and matches a known session ID
        if explicit_search.is_none()
            && trimmed.len() >= 6
            && trimmed
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            let mut pool = list_recent_sessions(backend, 50);
            let other = match backend {
                Backend::Agy => Backend::Pi,
                Backend::Pi => Backend::Agy,
            };
            pool.extend(list_recent_sessions(other, 50));
            if let Some(found) = pool.iter().find(|s| s.id.starts_with(trimmed)) {
                let reply = apply_session_selection(&ctx, found).await;
                if let Err(e) = ctx.tg.send_message(ctx.allowed_id, &reply, false).await {
                    eprintln!("tg-bridge: failed to send /resume reply: {e}");
                }
                return;
            }
        }

        // Otherwise treat argument as a search query across tabs
        let query = explicit_search.unwrap_or(trimmed).to_string();
        *ctx.resume_query.lock().await = Some(query.clone());

        let mut tab = ResumeTab::from_backend(backend);
        if search_sessions(backend, Some(&query), 1).is_empty() {
            let other = match backend {
                Backend::Agy => Backend::Pi,
                Backend::Pi => Backend::Agy,
            };
            if !search_sessions(other, Some(&query), 1).is_empty() {
                tab = ResumeTab::from_backend(other);
            }
        }

        let (text, keyboard) = render_resume_view(&ctx, tab, 0).await;
        if let Err(e) = ctx
            .tg
            .send_message_with_keyboard(ctx.allowed_id, &text, &keyboard)
            .await
        {
            eprintln!("tg-bridge: failed to send /resume search: {e}");
        }
        return;
    }

    *ctx.resume_query.lock().await = None;
    let tab = ResumeTab::from_backend(backend);
    let (text, keyboard) = render_resume_view(&ctx, tab, 0).await;
    if let Err(e) = ctx
        .tg
        .send_message_with_keyboard(ctx.allowed_id, &text, &keyboard)
        .await
    {
        eprintln!("tg-bridge: failed to send /resume keyboard: {e}");
    }
}

async fn render_resume_view(
    ctx: &AppContext,
    tab: ResumeTab,
    page: usize,
) -> (String, InlineKeyboardMarkup) {
    let query = ctx.resume_query.lock().await.clone();
    let (agy_active, pi_active, favorites) = {
        let st = ctx.state.lock().await;
        (
            st.agy_conversation_id.clone(),
            st.pi_session_id.clone(),
            st.favorites.clone(),
        )
    };

    let all_sessions = match tab {
        ResumeTab::Agy => search_sessions(Backend::Agy, query.as_deref(), 60),
        ResumeTab::Pi => search_sessions(Backend::Pi, query.as_deref(), 60),
        ResumeTab::Fav => list_favorite_sessions(&favorites, query.as_deref()),
    };

    let total = all_sessions.len();
    let total_pages = total.div_ceil(RESUME_PAGE_SIZE).max(1);
    let page = page.min(total_pages - 1);
    let start = page * RESUME_PAGE_SIZE;
    let slice = &all_sessions[start..(start + RESUME_PAGE_SIZE).min(total)];

    let mut header = format!("Sessions — {}", tab.title());
    if let Some(q) = &query {
        header.push_str(&format!(" (search: \"{q}\")"));
    }
    if total_pages > 1 {
        header.push_str(&format!(" [{}/{}]", page + 1, total_pages));
    }

    let mut lines = vec![header];
    let mut pick_buttons: Vec<InlineKeyboardButton> = Vec::new();
    let mut fav_buttons: Vec<InlineKeyboardButton> = Vec::new();

    if slice.is_empty() {
        let empty_msg = match (&query, tab) {
            (Some(q), _) => format!("No {} sessions matching \"{q}\".", tab.title()),
            (None, ResumeTab::Fav) => {
                "No favorite sessions yet. Tap ☆ next to any session or send /fav.".into()
            }
            (None, _) => format!("No recent {} sessions found.", tab.title()),
        };
        lines.push(empty_msg);
    } else {
        for (i, info) in slice.iter().enumerate() {
            let n = i + 1;
            let is_active = match info.backend {
                Backend::Agy => agy_active.as_deref() == Some(info.id.as_str()),
                Backend::Pi => pi_active.as_deref() == Some(info.id.as_str()),
            };
            let is_fav = favorites.contains(&BridgeState::fav_key(info.backend, &info.id));
            let active_mark = if is_active { "*" } else { "" };
            let star_mark = if is_fav { "★" } else { "" };
            let backend_tag = if tab == ResumeTab::Fav {
                format!("{}:", info.backend)
            } else {
                String::new()
            };

            lines.push(format!(
                "{n}.{active_mark}{star_mark} [{backend_tag}{}] {} ({})",
                info.workspace_label(),
                info.preview,
                info.short_id()
            ));

            pick_buttons.push(InlineKeyboardButton {
                text: format!("{n}{active_mark}"),
                callback_data: format!("pick:{}:{}", info.backend, info.id),
            });
            fav_buttons.push(InlineKeyboardButton {
                text: format!("{}{n}", if is_fav { "★" } else { "☆" }),
                callback_data: format!("fav:{}:{}:{}:{}", info.backend, info.id, tab.code(), page),
            });
        }
    }

    if query.is_none() {
        lines.push("Tip: /resume <keyword> to search".into());
    }

    let mut rows: Vec<Vec<InlineKeyboardButton>> = Vec::new();

    // Row 1: Agy / Pi / ★ Favs tabs
    let tab_btn = |t: ResumeTab| InlineKeyboardButton {
        text: if t == tab {
            format!("• {} •", t.title())
        } else {
            t.title().into()
        },
        callback_data: format!("tab:{}", t.code()),
    };
    rows.push(vec![
        tab_btn(ResumeTab::Agy),
        tab_btn(ResumeTab::Pi),
        tab_btn(ResumeTab::Fav),
    ]);

    // Session resume buttons + favorite toggle buttons
    if !pick_buttons.is_empty() {
        rows.push(pick_buttons);
        rows.push(fav_buttons);
    }

    // Navigation & actions row
    let mut nav_row: Vec<InlineKeyboardButton> = Vec::new();
    if page > 0 {
        nav_row.push(InlineKeyboardButton {
            text: "« Prev".into(),
            callback_data: format!("pg:{}:{}", tab.code(), page - 1),
        });
    }
    if page + 1 < total_pages {
        nav_row.push(InlineKeyboardButton {
            text: "Next »".into(),
            callback_data: format!("pg:{}:{}", tab.code(), page + 1),
        });
    }
    if query.is_some() {
        nav_row.push(InlineKeyboardButton {
            text: "✕ Clear search".into(),
            callback_data: format!("clr:{}", tab.code()),
        });
    }
    if let Some(new_backend) = match tab {
        ResumeTab::Agy => Some(Backend::Agy),
        ResumeTab::Pi => Some(Backend::Pi),
        ResumeTab::Fav => None,
    } {
        nav_row.push(InlineKeyboardButton {
            text: format!("+ New {new_backend}"),
            callback_data: format!("new:{new_backend}"),
        });
    }
    if !nav_row.is_empty() {
        rows.push(nav_row);
    }

    (
        lines.join("\n"),
        InlineKeyboardMarkup {
            inline_keyboard: rows,
        },
    )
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
    let msg_id = cq.message.as_ref().map(|m| m.message_id);

    // Tab switch: `tab:<agy|pi|fav>`
    if let Some(code) = data.strip_prefix("tab:") {
        if let Some(tab) = ResumeTab::parse(code) {
            let (text, keyboard) = render_resume_view(&ctx, tab, 0).await;
            update_resume_message(&ctx, msg_id, &text, &keyboard).await;
            let _ = ctx.tg.answer_callback_query(&cq.id, None).await;
        }
        return;
    }

    // Pagination: `pg:<tab>:<page>`
    if let Some(rest) = data.strip_prefix("pg:") {
        let mut parts = rest.splitn(2, ':');
        if let (Some(tab), Some(page)) = (
            parts.next().and_then(ResumeTab::parse),
            parts.next().and_then(|p| p.parse::<usize>().ok()),
        ) {
            let (text, keyboard) = render_resume_view(&ctx, tab, page).await;
            update_resume_message(&ctx, msg_id, &text, &keyboard).await;
            let _ = ctx.tg.answer_callback_query(&cq.id, None).await;
        }
        return;
    }

    // Clear search: `clr:<tab>`
    if let Some(code) = data.strip_prefix("clr:") {
        if let Some(tab) = ResumeTab::parse(code) {
            *ctx.resume_query.lock().await = None;
            let (text, keyboard) = render_resume_view(&ctx, tab, 0).await;
            update_resume_message(&ctx, msg_id, &text, &keyboard).await;
            let _ = ctx
                .tg
                .answer_callback_query(&cq.id, Some("Search cleared"))
                .await;
        }
        return;
    }

    // Toggle favorite: `fav:<backend>:<id>:<tab>:<page>`
    if let Some(rest) = data.strip_prefix("fav:") {
        let parts: Vec<&str> = rest.splitn(4, ':').collect();
        if parts.len() == 4
            && let (Some(backend), id, Some(tab), Ok(page)) = (
                Backend::parse(parts[0]),
                parts[1],
                ResumeTab::parse(parts[2]),
                parts[3].parse::<usize>(),
            )
        {
            let starred = {
                let mut st = ctx.state.lock().await;
                let s = st.toggle_favorite(backend, id);
                if let Err(e) = st.save(&ctx.state_path) {
                    eprintln!("tg-bridge: failed to save state: {e}");
                }
                s
            };
            let (text, keyboard) = render_resume_view(&ctx, tab, page).await;
            update_resume_message(&ctx, msg_id, &text, &keyboard).await;
            let toast = if starred {
                "★ Favorited"
            } else {
                "☆ Unfavorited"
            };
            let _ = ctx.tg.answer_callback_query(&cq.id, Some(toast)).await;
        }
        return;
    }

    // New session: `new:<backend>`
    if let Some(code) = data.strip_prefix("new:") {
        if let Some(backend) = Backend::parse(code) {
            let mut st = ctx.state.lock().await;
            st.backend = backend;
            st.reset_active_session();
            if let Err(e) = st.save(&ctx.state_path) {
                eprintln!("tg-bridge: failed to save state: {e}");
            }
            drop(st);
            let _ = ctx
                .tg
                .answer_callback_query(&cq.id, Some("Fresh session"))
                .await;
            let _ = ctx
                .tg
                .send_message(
                    ctx.allowed_id,
                    &format!("Started fresh {backend} session."),
                    false,
                )
                .await;
        }
        return;
    }

    // Resume session: `pick:<backend>:<id>` (plus legacy `resume:<backend>:<id>`)
    let pick_rest = data
        .strip_prefix("pick:")
        .or_else(|| data.strip_prefix("resume:"));
    let Some(rest) = pick_rest else {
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
        let found = list_recent_sessions(backend, 200)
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
    if let Err(e) = ctx.tg.send_markdown(ctx.allowed_id, &reply, false).await {
        eprintln!("tg-bridge: failed to send callback confirmation: {e}");
    }
}

async fn update_resume_message(
    ctx: &AppContext,
    msg_id: Option<i64>,
    text: &str,
    keyboard: &InlineKeyboardMarkup,
) {
    let res = match msg_id {
        Some(id) => {
            ctx.tg
                .edit_message_text(ctx.allowed_id, id, text, keyboard)
                .await
        }
        None => {
            ctx.tg
                .send_message_with_keyboard(ctx.allowed_id, text, keyboard)
                .await
        }
    };
    if let Err(e) = res {
        eprintln!("tg-bridge: failed to update /resume view: {e}");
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
    let workdir_display = st.workdir.display().to_string();
    drop(st);

    let mut out = format!(
        "Resumed **{}** session `{}`\nWorkdir: `{}`",
        info.backend,
        info.short_id(),
        workdir_display
    );

    let recent = get_recent_messages(info.backend, &info.id, 2);
    if !recent.is_empty() {
        out.push_str("\n\n**Last messages:**");
        for msg in recent {
            let speaker = if msg.is_user { "Lucky" } else { "Ciel" };
            out.push_str(&format!("\n**{speaker}:** {}", msg.text));
        }
    }

    out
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

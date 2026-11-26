mod backend;
mod commands;
mod format;
mod limits;
mod media;
mod pulse;
mod sessions;
mod state;
mod telegram;

use anyhow::{Context, Result, anyhow};
use backend::{RunnerConfig, run_prompt};
use clap::{Args, Parser, Subcommand};
use commands::{
    Command, format_status, handle_backend, handle_cd, handle_thinking, handle_trace, help_text,
    parse_command,
};
use media::{
    Attachment, MAX_UPLOAD_DOC_BYTES, MAX_UPLOAD_PHOTO_BYTES, build_media_prompt,
    download_attachment, extract_attachment, transcribe_audio, validate_upload_path,
};
use pulse::{
    PulseState, Reminder, collect_signals, default_pulse_path, format_relative_eta, now_unix,
    parse_relative_duration, parse_reminder_args,
};
use sessions::{
    SessionInfo, get_recent_messages, list_favorite_sessions, list_recent_sessions, search_sessions,
};
use state::{Backend, BridgeState};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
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
    /// Send a notification message, photo, or file to the allowlisted chat
    Send {
        /// Send silently without notification sound
        #[arg(long)]
        silent: bool,

        /// Send a photo image (compressed preview, max 10 MB)
        #[arg(long, conflicts_with = "file")]
        photo: Option<PathBuf>,

        /// Send an arbitrary file/document (uncompressed, max 50 MB)
        #[arg(long, conflicts_with = "photo")]
        file: Option<PathBuf>,

        /// Message text or optional caption (reads stdin if omitted or "-" for text-only sends)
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
    pulse_path: PathBuf,
    pulse: Mutex<PulseState>,
    proactive_running: AtomicBool,
    bg_running: AtomicUsize,
    last_user_activity: AtomicU64,
    pending_reply_context: Mutex<Option<String>>,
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
        Subcommands::Send {
            silent,
            photo,
            file,
            message,
        } => {
            if let Some(photo_path) = photo {
                let safe = validate_upload_path(&photo_path, MAX_UPLOAD_PHOTO_BYTES)?;
                let caption = (!message.is_empty()).then(|| message.join(" "));
                tg.send_photo(chat_id, &safe, caption.as_deref(), silent)
                    .await?;
            } else if let Some(file_path) = file {
                let safe = validate_upload_path(&file_path, MAX_UPLOAD_DOC_BYTES)?;
                let caption = (!message.is_empty()).then(|| message.join(" "));
                tg.send_document(chat_id, &safe, caption.as_deref(), silent)
                    .await?;
            } else {
                let text = read_send_text(&message)?;
                tg.send_markdown(chat_id, &text, silent).await?;
            }
            Ok(())
        }
        Subcommands::Serve {
            state_file,
            agy_bin,
            pi_bin,
        } => {
            let state_path = state_file.unwrap_or_else(default_state_path);
            let initial_state = BridgeState::load(&state_path)?;
            let pulse_path = default_pulse_path(&state_path);
            let initial_pulse = PulseState::load(&pulse_path)?;
            let ctx = Arc::new(AppContext {
                tg,
                allowed_id: chat_id,
                state_path,
                state: Mutex::new(initial_state),
                pulse_path,
                pulse: Mutex::new(initial_pulse),
                proactive_running: AtomicBool::new(false),
                bg_running: AtomicUsize::new(0),
                last_user_activity: AtomicU64::new(now_unix()),
                pending_reply_context: Mutex::new(None),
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
            ("remind", "Set or list reminders (30m, 18:30, daily, every)"),
            (
                "pulse",
                "Tune proactive check-ins (on|off|status|now|every|toggle)",
            ),
            (
                "bg",
                "Run a read-only background task without blocking chat",
            ),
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

    // Background proactive pulse & reminder loop (strictly isolated from active chat).
    tokio::spawn(pulse_loop(Arc::clone(&ctx)));
    // Background 5h/weekly quota sync (bot About bio + silent pinned status message).
    tokio::spawn(limits_sync_loop(Arc::clone(&ctx)));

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

                    ctx.last_user_activity.store(now_unix(), Ordering::Relaxed);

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
            Command::Remind(arg) => handle_remind(&ctx, arg.as_deref()).await,
            Command::Pulse(arg) => {
                handle_pulse(Arc::clone(&ctx), arg.as_deref()).await;
                return;
            }
            Command::Bg(arg) => {
                handle_bg(Arc::clone(&ctx), arg.as_deref()).await;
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
    mut prompt_chunk: String,
    media_group_id: Option<String>,
    debounce_delay: Duration,
) {
    // If Lucky tapped [Reply to this] on a proactive ping, prepend its context once.
    if let Some(reply_ctx) = ctx.pending_reply_context.lock().await.take() {
        prompt_chunk =
            format!("[Continuing from Ciel's proactive ping:\n\"{reply_ctx}\"]\n\n{prompt_chunk}");
    }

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

            let result = run_prompt(
                &ctx.runner,
                backend,
                session_id.as_deref(),
                thinking_level.as_deref(),
                &workdir,
                &current_prompt,
                current_cancel_rx,
            )
            .await;

            typing_handle.abort();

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
                .send_reply_with_thinking(ctx.allowed_id, thinking.as_deref(), &reply, false)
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

    // Reply-to-ping button: `reply:<ping_id>` (current chat) or `replynew:<ping_id>` (fresh chat)
    if let Some((start_new, ping_id)) = data
        .strip_prefix("replynew:")
        .map(|id| (true, id))
        .or_else(|| data.strip_prefix("reply:").map(|id| (false, id)))
    {
        let ping_text = {
            let p = ctx.pulse.lock().await;
            p.recent_pings.get(ping_id).cloned()
        };
        match ping_text {
            Some(text) => {
                *ctx.pending_reply_context.lock().await = Some(text);
                let ack = if start_new {
                    let mut st = ctx.state.lock().await;
                    st.reset_active_session();
                    let backend = st.backend;
                    if let Err(e) = st.save(&ctx.state_path) {
                        eprintln!("tg-bridge: failed to save state: {e}");
                    }
                    format!(
                        "Started a fresh {backend} session with that ping loaded — send your reply below."
                    )
                } else {
                    "Context loaded — send your reply below and Ciel will bring that ping into your active chat."
                        .into()
                };
                let _ = ctx
                    .tg
                    .answer_callback_query(
                        &cq.id,
                        Some(if start_new {
                            "Fresh chat ready"
                        } else {
                            "Context loaded"
                        }),
                    )
                    .await;
                let _ = ctx.tg.send_message(ctx.allowed_id, &ack, true).await;
            }
            None => {
                let _ = ctx
                    .tg
                    .answer_callback_query(&cq.id, Some("Ping expired"))
                    .await;
            }
        }
        return;
    }

    // Snooze reminder button: `snooze:<30m|2h>:<ping_id>`
    if let Some(rest) = data.strip_prefix("snooze:") {
        let mut parts = rest.splitn(2, ':');
        if let (Some(dur_str), Some(ping_id)) = (parts.next(), parts.next())
            && let Some(secs) = parse_relative_duration(dur_str)
        {
            let maybe_note = {
                let p = ctx.pulse.lock().await;
                p.recent_pings.get(ping_id).cloned()
            };
            match maybe_note {
                Some(raw_text) => {
                    let note = raw_text
                        .strip_prefix("⏰ **Reminder:** ")
                        .unwrap_or(&raw_text)
                        .to_string();
                    let due = now_unix() + secs;
                    let mut p = ctx.pulse.lock().await;
                    p.reminders.push(Reminder {
                        id: uuid::Uuid::new_v4().to_string()[..8].to_string(),
                        due_unix: due,
                        note: note.clone(),
                        repeat: None,
                    });
                    p.reminders.sort_by_key(|r| r.due_unix);
                    let _ = p.save(&ctx.pulse_path);
                    drop(p);
                    let _ = ctx
                        .tg
                        .answer_callback_query(&cq.id, Some(&format!("Snoozed {dur_str}")))
                        .await;
                    let _ = ctx
                        .tg
                        .send_message(
                            ctx.allowed_id,
                            &format!("Snoozed for {dur_str}: {note}"),
                            true,
                        )
                        .await;
                }
                None => {
                    let _ = ctx
                        .tg
                        .answer_callback_query(&cq.id, Some("Reminder expired"))
                        .await;
                }
            }
        }
        return;
    }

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

async fn handle_remind(ctx: &AppContext, arg: Option<&str>) -> String {
    let now = now_unix();
    let Some(raw) = arg.map(str::trim).filter(|s| !s.is_empty()) else {
        return format_reminders_list(ctx, now).await;
    };

    match raw.to_ascii_lowercase().as_str() {
        "list" | "ls" => return format_reminders_list(ctx, now).await,
        "clear" => {
            let mut p = ctx.pulse.lock().await;
            let count = p.reminders.len();
            p.reminders.clear();
            let _ = p.save(&ctx.pulse_path);
            return format!("Cleared {count} reminder(s).");
        }
        _ => {}
    }

    match parse_reminder_args(raw, now) {
        Ok((due_unix, note, repeat)) => {
            let eta = format_relative_eta(due_unix, now);
            let repeat_suffix = repeat
                .as_ref()
                .map(|r| format!(" ({})", r.label()))
                .unwrap_or_default();
            let mut p = ctx.pulse.lock().await;
            p.reminders.push(Reminder {
                id: uuid::Uuid::new_v4().to_string()[..8].to_string(),
                due_unix,
                note: note.clone(),
                repeat,
            });
            p.reminders.sort_by_key(|r| r.due_unix);
            if let Err(e) = p.save(&ctx.pulse_path) {
                eprintln!("tg-bridge: failed to save pulse state: {e}");
            }
            format!("Reminder set for {eta} from now{repeat_suffix}: {note}")
        }
        Err(e) => format!("{e}"),
    }
}

async fn format_reminders_list(ctx: &AppContext, now: u64) -> String {
    let p = ctx.pulse.lock().await;
    if p.reminders.is_empty() {
        return "No active reminders. Usage: /remind <30m|2h|18:30|daily HH:MM|every ...> <note>"
            .into();
    }
    let mut lines = vec!["Active reminders:".to_string()];
    for (i, r) in p.reminders.iter().enumerate() {
        let rep = r
            .repeat
            .as_ref()
            .map(|s| format!(" [{}]", s.label()))
            .unwrap_or_default();
        lines.push(format!(
            "{}. in {}{} — {}",
            i + 1,
            format_relative_eta(r.due_unix, now),
            rep,
            r.note
        ));
    }
    lines.join("\n")
}

async fn handle_pulse(ctx: Arc<AppContext>, arg: Option<&str>) {
    let raw = arg.map(str::trim).unwrap_or("");
    let lower = raw.to_ascii_lowercase();

    if let Some(rest) = lower.strip_prefix("every ") {
        let spec = rest.trim();
        let msg = match parse_relative_duration(spec) {
            Some(secs) => {
                let mins = (secs / 60).clamp(5, 24 * 60);
                let mut p = ctx.pulse.lock().await;
                p.interval_mins = mins;
                let _ = p.save(&ctx.pulse_path);
                format!("Pulse check interval set to {mins}m.")
            }
            None => {
                format!("Invalid interval '{spec}'. Examples: /pulse every 15m, /pulse every 1h")
            }
        };
        let _ = ctx.tg.send_message(ctx.allowed_id, &msg, false).await;
        return;
    }

    if let Some(rest) = lower.strip_prefix("toggle ") {
        let mut p = ctx.pulse.lock().await;
        let msg = match p.watches.toggle(rest.trim()) {
            Ok((name, enabled)) => {
                let _ = p.save(&ctx.pulse_path);
                format!(
                    "Watcher '{name}' is now {}.",
                    if enabled { "on" } else { "off" }
                )
            }
            Err(e) => format!("{e}"),
        };
        drop(p);
        let _ = ctx.tg.send_message(ctx.allowed_id, &msg, false).await;
        return;
    }

    match lower.as_str() {
        "on" | "enable" => {
            let mut p = ctx.pulse.lock().await;
            p.enabled = true;
            let _ = p.save(&ctx.pulse_path);
            let _ = ctx
                .tg
                .send_message(ctx.allowed_id, "Proactive pulse enabled.", false)
                .await;
        }
        "off" | "disable" => {
            let mut p = ctx.pulse.lock().await;
            p.enabled = false;
            let _ = p.save(&ctx.pulse_path);
            let _ = ctx
                .tg
                .send_message(
                    ctx.allowed_id,
                    "Proactive pulse disabled (explicit /remind timers still fire).",
                    false,
                )
                .await;
        }
        "now" => {
            let _ = ctx
                .tg
                .send_message(ctx.allowed_id, "Running a proactive pulse check...", true)
                .await;
            tokio::spawn(run_pulse_check(ctx, true));
        }
        _ => {
            let p = ctx.pulse.lock().await;
            let state_str = if p.enabled { "on" } else { "off" };
            let running = if ctx.proactive_running.load(Ordering::Relaxed) {
                "running"
            } else {
                "idle"
            };
            let bg_active = ctx.bg_running.load(Ordering::Relaxed);
            let brief = p.last_brief_date.as_deref().unwrap_or("(never)");
            let msg = format!(
                "Pulse: {state_str} ({running})\nInterval: {}m\nLast brief: {brief}\nReminders: {}\nBackground jobs: {bg_active}/2\nWatchers: {}\nCommands: /pulse on|off|status|now|every <dur>|toggle <watcher>",
                p.interval_mins,
                p.reminders.len(),
                p.watches.summary()
            );
            drop(p);
            let _ = ctx.tg.send_message(ctx.allowed_id, &msg, false).await;
        }
    }
}

async fn handle_bg(ctx: Arc<AppContext>, arg: Option<&str>) {
    let Some(task) = arg.map(str::trim).filter(|s| !s.is_empty()) else {
        let _ = ctx
            .tg
            .send_message(
                ctx.allowed_id,
                "Usage: /bg <read-only research or audit task>",
                false,
            )
            .await;
        return;
    };

    let current = ctx.bg_running.fetch_add(1, Ordering::SeqCst);
    if current >= 2 {
        ctx.bg_running.fetch_sub(1, Ordering::SeqCst);
        let _ = ctx
            .tg
            .send_message(
                ctx.allowed_id,
                "Already running 2 background jobs — wait for one to finish first.",
                false,
            )
            .await;
        return;
    }

    let _ = ctx
        .tg
        .send_message(
            ctx.allowed_id,
            "🔬 Background task started — keep chatting normally, Ciel will ping you when it's done.",
            true,
        )
        .await;

    let task_owned = task.to_string();
    let (workdir, thinking_level) = {
        let st = ctx.state.lock().await;
        (st.workdir.clone(), st.thinking_level.clone())
    };

    tokio::spawn(async move {
        let prompt = format!(
            "You are running an isolated READ-ONLY background task requested via /bg on Telegram.\n\
             Do NOT edit files, run mutating commands, touch secrets, or trigger sudo/pushes.\n\
             Be thorough but concise in Ciel's third-person voice.\n\n\
             Task:\n{task_owned}"
        );
        let (_cancel_tx, cancel_rx) = oneshot::channel();
        let res = run_prompt(
            &ctx.runner,
            Backend::Agy,
            None,
            thinking_level.as_deref(),
            &workdir,
            &prompt,
            cancel_rx,
        )
        .await;

        ctx.bg_running.fetch_sub(1, Ordering::SeqCst);

        match res {
            Ok(outcome) => {
                let text = format!("🔬 **Background result:**\n\n{}", outcome.response.trim());
                send_proactive_ping(&ctx, &text, false).await;
            }
            Err(e) => {
                let _ = ctx
                    .tg
                    .send_message(
                        ctx.allowed_id,
                        &format!("Background task error: {e}"),
                        false,
                    )
                    .await;
            }
        }
    });
}

async fn pulse_loop(ctx: Arc<AppContext>) {
    let mut last_full_check = Instant::now() - Duration::from_secs(60 * 60);
    // Short startup grace period so daemon stabilizes first.
    tokio::time::sleep(Duration::from_secs(20)).await;

    loop {
        // 1. Fire any due explicit /remind timers (checked every 30s).
        let due_reminders = {
            let mut p = ctx.pulse.lock().await;
            let due = p.pop_due_reminders(now_unix());
            if !due.is_empty() {
                let _ = p.save(&ctx.pulse_path);
            }
            due
        };

        for r in due_reminders {
            let text = format!("⏰ **Reminder:** {}", r.note);
            send_proactive_ping(&ctx, &text, true).await;
        }

        // 2. Periodic Stage-1 pulse check (default every 30 min).
        let (enabled, interval_secs) = {
            let p = ctx.pulse.lock().await;
            (p.enabled, p.interval_mins.max(5) * 60)
        };
        if enabled && last_full_check.elapsed() >= Duration::from_secs(interval_secs) {
            last_full_check = Instant::now();
            let ctx_clone = Arc::clone(&ctx);
            tokio::spawn(run_pulse_check(ctx_clone, false));
        }

        tokio::time::sleep(Duration::from_secs(30)).await;
    }
}

async fn run_pulse_check(ctx: Arc<AppContext>, forced: bool) {
    // Yield completely if Lucky is actively chatting or just sent a message (< 2 min).
    if !forced {
        let busy =
            ctx.active_task.lock().await.is_some() || !ctx.pending_inputs.lock().await.is_empty();
        let recent_user =
            now_unix().saturating_sub(ctx.last_user_activity.load(Ordering::Relaxed)) < 120;
        if busy || recent_user {
            return;
        }
    }

    // At most 1 proactive check running at a time (completely separate from active_task).
    if ctx
        .proactive_running
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }

    let signals = {
        let mut p = ctx.pulse.lock().await;
        let last_user = ctx.last_user_activity.load(Ordering::Relaxed);
        let sig = collect_signals(&mut p, now_unix(), last_user, forced);
        let _ = p.save(&ctx.pulse_path);
        sig
    };

    if !signals.has_anything() {
        ctx.proactive_running.store(false, Ordering::SeqCst);
        return;
    }

    let prompt = signals.build_prompt(forced);
    let workdir = { ctx.state.lock().await.workdir.clone() };
    let (_cancel_tx, cancel_rx) = oneshot::channel();

    // Always run proactive synthesis on Agy in an isolated ephemeral session (session_id: None)
    // so it NEVER touches Lucky's active chat session.
    let res = run_prompt(
        &ctx.runner,
        Backend::Agy,
        None,
        Some("low"),
        &workdir,
        &prompt,
        cancel_rx,
    )
    .await;

    ctx.proactive_running.store(false, Ordering::SeqCst);

    match res {
        Ok(outcome) => {
            let reply = outcome.response.trim();
            if reply.is_empty() || reply.eq_ignore_ascii_case("NOOP") {
                return;
            }
            send_proactive_ping(&ctx, reply, false).await;
        }
        Err(e) => {
            eprintln!("tg-bridge: proactive pulse error: {e}");
            if forced {
                let _ = ctx
                    .tg
                    .send_message(ctx.allowed_id, &format!("Pulse check failed: {e}"), false)
                    .await;
            }
        }
    }
}

async fn send_proactive_ping(ctx: &AppContext, text: &str, with_snooze: bool) {
    let ping_id = {
        let mut p = ctx.pulse.lock().await;
        let id = p.record_ping(text);
        let _ = p.save(&ctx.pulse_path);
        id
    };

    let mut rows = vec![vec![
        InlineKeyboardButton {
            text: "💬 Reply here".into(),
            callback_data: format!("reply:{ping_id}"),
        },
        InlineKeyboardButton {
            text: "🆕 New chat".into(),
            callback_data: format!("replynew:{ping_id}"),
        },
    ]];
    if with_snooze {
        rows.push(vec![
            InlineKeyboardButton {
                text: "⏰ Snooze 30m".into(),
                callback_data: format!("snooze:30m:{ping_id}"),
            },
            InlineKeyboardButton {
                text: "⏰ Snooze 2h".into(),
                callback_data: format!("snooze:2h:{ping_id}"),
            },
        ]);
    }

    let keyboard = InlineKeyboardMarkup {
        inline_keyboard: rows,
    };

    if let Err(e) = ctx
        .tg
        .send_markdown_with_keyboard(ctx.allowed_id, text, &keyboard)
        .await
    {
        eprintln!("tg-bridge: failed to send proactive ping: {e}");
    }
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

async fn limits_sync_loop(ctx: Arc<AppContext>) {
    let mut last_bio: Option<String> = None;
    let mut last_pin: Option<String> = None;
    let mut interval = tokio::time::interval(Duration::from_secs(300));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        interval.tick().await;
        sync_limits_once(&ctx, &mut last_bio, &mut last_pin).await;
    }
}

async fn sync_limits_once(
    ctx: &Arc<AppContext>,
    last_bio: &mut Option<String>,
    last_pin: &mut Option<String>,
) {
    let Some(status) = limits::read_limits_status() else {
        return;
    };

    if last_bio.as_deref() != Some(status.short_description.as_str()) {
        match ctx
            .tg
            .set_my_short_description(&status.short_description)
            .await
        {
            Ok(()) => {
                *last_bio = Some(status.short_description.clone());
            }
            Err(e) => eprintln!("tg-bridge: setMyShortDescription warning: {e}"),
        }
    }

    if last_pin.as_deref() == Some(status.pinned_text.as_str()) {
        return;
    }

    let existing_id = { ctx.state.lock().await.limits_pin_message_id };

    if let Some(msg_id) = existing_id {
        match ctx
            .tg
            .edit_plain_message_text(ctx.allowed_id, msg_id, &status.pinned_text)
            .await
        {
            Ok(()) => {
                *last_pin = Some(status.pinned_text);
                return;
            }
            Err(e) => {
                let err_str = e.to_string().to_ascii_lowercase();
                let unrecoverable = err_str.contains("message to edit not found")
                    || err_str.contains("message can't be edited")
                    || err_str.contains("message_id_invalid");
                if !unrecoverable {
                    eprintln!("tg-bridge: limits pin edit warning: {e}");
                    return;
                }
                eprintln!("tg-bridge: limits pin message {msg_id} gone ({e}); recreating");
            }
        }
    }

    match ctx
        .tg
        .send_message_returning_id(ctx.allowed_id, &status.pinned_text, true)
        .await
    {
        Ok(new_id) => {
            if let Err(e) = ctx.tg.pin_chat_message(ctx.allowed_id, new_id, true).await {
                eprintln!("tg-bridge: pinChatMessage warning: {e}");
            }
            {
                let mut st = ctx.state.lock().await;
                st.limits_pin_message_id = Some(new_id);
                if let Err(e) = st.save(&ctx.state_path) {
                    eprintln!("tg-bridge: failed to save limits_pin_message_id: {e}");
                }
            }
            *last_pin = Some(status.pinned_text);
        }
        Err(e) => eprintln!("tg-bridge: limits pin send warning: {e}"),
    }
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

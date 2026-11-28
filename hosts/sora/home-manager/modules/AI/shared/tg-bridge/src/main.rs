mod backend;
mod commands;
mod dots;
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
use dots::{DeliveryState, Kind};
use media::{
    Attachment, MAX_UPLOAD_DOC_BYTES, MAX_UPLOAD_PHOTO_BYTES, build_media_prompt,
    download_attachment, extract_attachment, transcribe_audio, validate_upload_path,
};
use pulse::{
    PulseState, Reminder, default_pulse_path, format_relative_eta, now_unix,
    parse_relative_duration, parse_reminder_args,
};
use sessions::{
    SessionInfo, get_recent_messages, is_valid_session_id, list_favorite_sessions,
    list_recent_sessions, search_sessions,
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

        /// Optional public GitHub owner/repo to watch for releases
        #[arg(long, env = "TG_DOTS_RELEASE_REPO")]
        release_repo: Option<String>,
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
    reaction: Option<(i64, tokio::task::JoinHandle<Result<()>>)>,
}

struct AppContext {
    tg: TelegramClient,
    allowed_id: i64,
    state_path: PathBuf,
    state: Mutex<BridgeState>,
    pulse_path: PathBuf,
    release_repo: Option<String>,
    pulse: Mutex<PulseState>,
    proactive_running: AtomicBool,
    dots_run_failed: AtomicBool,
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
            release_repo,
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
                release_repo,
                pulse: Mutex::new(initial_pulse),
                proactive_running: AtomicBool::new(false),
                dots_run_failed: AtomicBool::new(false),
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
            ("dots", "Manage Ciel Dots (on|off|status|now|every|toggle)"),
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
    // Background 5h/weekly quota sync (silent pinned status bar).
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

                    if let Some(reaction) = update.message_reaction {
                        if reaction.chat.id == ctx.allowed_id
                            && reaction.user.is_some_and(|u| u.id == ctx.allowed_id)
                            && let Some(emoji) = reaction
                                .new_reaction
                                .iter()
                                .filter_map(|r| r.emoji.as_deref())
                                .find(|e| matches!(*e, "👍" | "👎"))
                        {
                            let ping = ctx
                                .pulse
                                .lock()
                                .await
                                .dots
                                .message_pings
                                .get(&reaction.message_id)
                                .cloned();
                            if let Some(ping) = ping
                                && let Err(e) = dot_feedback(&ctx, &ping, None, emoji == "👎").await
                            {
                                eprintln!("tg-bridge: could not save feedback: {e}");
                            }
                        }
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

                    let reply = if let Some(parent) = &msg.reply_to_message {
                        let state = ctx.pulse.lock().await;
                        state
                            .dots
                            .message_pings
                            .get(&parent.message_id)
                            .and_then(|id| state.recent_pings.get(id))
                            .cloned()
                    } else {
                        None
                    };

                    if let Some(text) = msg.text.as_deref().map(str::trim).filter(|s| !s.is_empty())
                    {
                        handle_message(Arc::clone(&ctx), text.to_string(), msg.message_id, reply)
                            .await;
                    } else if let Some(att) = extract_attachment(&msg) {
                        handle_media_message(
                            Arc::clone(&ctx),
                            att,
                            msg.caption,
                            msg.media_group_id,
                            msg.message_id,
                            reply,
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

async fn handle_message(
    ctx: Arc<AppContext>,
    text: String,
    message_id: i64,
    reply: Option<String>,
) {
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
                let dropped = std::mem::take(&mut *ctx.pending_inputs.lock().await);
                let cleared = dropped.len();
                clear_queue_reactions(&ctx, dropped);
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

    enqueue_input(ctx, text, None, message_id, reply).await;
}

const DEBOUNCE_DELAY: Duration = Duration::from_millis(10_000);

async fn handle_media_message(
    ctx: Arc<AppContext>,
    att: Attachment,
    caption: Option<String>,
    media_group_id: Option<String>,
    message_id: i64,
    reply: Option<String>,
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
        enqueue_input(ctx, chunk, media_group_id, message_id, reply).await;
    });
}

async fn enqueue_input(
    ctx: Arc<AppContext>,
    mut prompt_chunk: String,
    media_group_id: Option<String>,
    message_id: i64,
    reply: Option<String>,
) {
    let legacy_reply = ctx.pending_reply_context.lock().await.take();
    if let Some(reply_ctx) = reply.or(legacy_reply) {
        prompt_chunk = format!(
            "{}\n\nUser input:\n{prompt_chunk}",
            dots::untrusted_context(&reply_ctx)
        );
    }

    let is_busy = {
        let active = ctx.active_task.lock().await;
        let mut q = ctx.pending_inputs.lock().await;
        let busy = active.is_some();
        let same_album = media_group_id.is_some()
            && q.last().and_then(|last| last.media_group_id.as_deref())
                == media_group_id.as_deref();
        let reaction = (busy && !same_album).then(|| {
            let tg = ctx.tg.clone();
            let chat = ctx.allowed_id;
            let len = q.len() + 1;
            (
                message_id,
                tokio::spawn(async move {
                    let applied = tg.set_reaction(chat, message_id, Some("👀")).await;
                    if applied.is_err() {
                        let _ = tg
                            .send_message(chat, &format!("Queued ({len} pending)."), true)
                            .await;
                    }
                    applied
                }),
            )
        });
        q.push(PendingInput {
            prompt_chunk,
            media_group_id,
            reaction,
        });
        busy
    };
    if is_busy {
        return;
    }

    let my_gen = {
        let mut gen_guard = ctx.debounce_gen.lock().await;
        *gen_guard += 1;
        *gen_guard
    };

    let ctx_clone = Arc::clone(&ctx);
    tokio::spawn(async move {
        tokio::time::sleep(DEBOUNCE_DELAY).await;
        if *ctx_clone.debounce_gen.lock().await != my_gen {
            return;
        }
        flush_pending_if_idle(ctx_clone).await;
    });
}

fn clear_queue_reactions(ctx: &AppContext, items: Vec<PendingInput>) {
    for (id, applied) in items.into_iter().filter_map(|item| item.reaction) {
        let tg = ctx.tg.clone();
        let chat = ctx.allowed_id;
        tokio::spawn(async move {
            // Even a timed-out set may have reached Telegram.
            let _ = applied.await;
            let _ = tg.set_reaction(chat, id, None).await;
        });
    }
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
        let prompt = combine_pending_inputs(&batch);
        clear_queue_reactions(&ctx, batch);
        (cancel_rx, prompt)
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
                    let prompt = combine_pending_inputs(&batch);
                    clear_queue_reactions(&ctx, batch);
                    Some((prompt, next_rx))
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

    if let Some((dismiss, ping)) = data
        .strip_prefix("dotdismiss:")
        .map(|ping| (true, ping))
        .or_else(|| data.strip_prefix("dotsnooze:").map(|ping| (false, ping)))
    {
        let until = (!dismiss).then(|| now_unix() + 1800);
        let ack = match dot_feedback(&ctx, ping, until, dismiss).await {
            Ok(true) if dismiss => "Dismissed until evidence changes",
            Ok(true) => "Snoozed; Ciel Dots will recheck in 30m or later",
            Ok(false) => "This finding has changed or resolved",
            Err(_) => "Could not save feedback",
        };
        let _ = ctx.tg.answer_callback_query(&cq.id, Some(ack)).await;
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
                p.dots.reminder_notes.get(ping_id).cloned().or_else(|| {
                    p.recent_pings
                        .get(ping_id)
                        .and_then(|text| text.strip_prefix("⏰ **Reminder:** "))
                        .map(str::to_owned)
                })
            };
            match maybe_note {
                Some(raw_text) => {
                    let note = raw_text;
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
        if !is_valid_session_id(target) {
            let _ = ctx
                .tg
                .answer_callback_query(&cq.id, Some("Invalid session ID"))
                .await;
            return;
        }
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
                format!("Ciel Dots interval set to {mins}m.")
            }
            None => {
                format!("Invalid interval '{spec}'. Examples: /dots every 15m, /dots every 1h")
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
                .send_message(ctx.allowed_id, "Ciel Dots enabled.", false)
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
                    "Ciel Dots disabled (explicit /remind timers still fire).",
                    false,
                )
                .await;
        }
        "now" => {
            let _ = ctx
                .tg
                .send_message(ctx.allowed_id, "Running a Ciel Dots check...", true)
                .await;
            tokio::spawn(run_pulse_check(ctx, true, now_unix()));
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
            let last_run = dots::clock(p.dots.last_run);
            let success = dots::clock(p.dots.last_success);
            let last_error = if p.dots.error.is_empty() {
                "none"
            } else {
                &p.dots.error
            };
            let uncertain = p
                .dots
                .outbox
                .values()
                .filter(|d| d.state == DeliveryState::Uncertain)
                .count();
            let pending = p.dots.outbox.len() - uncertain;
            let run_error = if ctx.dots_run_failed.load(Ordering::Relaxed) {
                "\nA Ciel Dots check failed before its results could be saved."
            } else {
                ""
            };
            let msg = format!(
                "Ciel Dots: {state_str} ({running})\nInterval: {}m\nLast brief: {brief}\nReminders: {}\nBackground jobs: {bg_active}/2\nLast scheduled check: {last_run}\nLast successful check: {success}\nLast watcher error: {last_error}{run_error}\nDelivery: {pending} pending, {uncertain} uncertain (not retried)\nWatchers: {}\nCommands: /dots on|off|status|now|every <dur>|toggle <watcher>",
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
                if let Err(e) = save_pulse(&ctx, |p| {
                    for part in telegram::split_message(&text, 1900) {
                        p.dots.enqueue(part, Kind::Background, false);
                    }
                })
                .await
                {
                    eprintln!("tg-bridge: could not queue background result: {e}");
                    let _ = ctx
                        .tg
                        .send_message(
                            ctx.allowed_id,
                            "Could not save the background result.",
                            false,
                        )
                        .await;
                }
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

async fn save_pulse(ctx: &AppContext, update: impl FnOnce(&mut PulseState)) -> Result<()> {
    let mut state = ctx.pulse.lock().await;
    let mut next = state.clone();
    update(&mut next);
    next.save(&ctx.pulse_path)?;
    *state = next;
    Ok(())
}

async fn dot_feedback(
    ctx: &AppContext,
    ping: &str,
    snooze: Option<u64>,
    dismiss: bool,
) -> Result<bool> {
    let mut applied = false;
    save_pulse(ctx, |p| applied = p.dots.feedback(ping, snooze, dismiss)).await?;
    Ok(applied)
}

async fn pulse_loop(ctx: Arc<AppContext>) {
    tokio::time::sleep(Duration::from_secs(20)).await;
    loop {
        let now = now_unix();
        let (reminder_due, check_due) = {
            let state = ctx.pulse.lock().await;
            let due = state
                .dots
                .last_run
                .saturating_add(state.interval_mins.max(5) * 60);
            (
                state.reminders.first().is_some_and(|r| r.due_unix <= now),
                (state.enabled && due <= now).then_some(if state.dots.last_run == 0 {
                    now
                } else {
                    due
                }),
            )
        };
        if reminder_due && let Err(e) = save_pulse(&ctx, |p| p.enqueue_due_reminders(now)).await {
            eprintln!("tg-bridge: Ciel Dots could not stage reminders: {e}");
        }
        if let Some(due) = check_due {
            tokio::spawn(run_pulse_check(Arc::clone(&ctx), false, due));
        }
        for _ in 0..8 {
            match deliver_dot(&ctx).await {
                Ok(true) => {}
                Ok(false) => break,
                Err(e) => {
                    eprintln!("tg-bridge: Ciel Dots delivery state: {e}");
                    break;
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
}

async fn run_pulse_check(ctx: Arc<AppContext>, forced: bool, due: u64) {
    if !forced {
        let busy =
            ctx.active_task.lock().await.is_some() || !ctx.pending_inputs.lock().await.is_empty();
        let recent =
            now_unix().saturating_sub(ctx.last_user_activity.load(Ordering::Relaxed)) < 120;
        if busy || recent {
            return;
        }
    }
    if ctx.proactive_running.swap(true, Ordering::SeqCst) {
        if forced {
            let _ = ctx
                .tg
                .send_message(ctx.allowed_id, "Ciel Dots is already checking.", true)
                .await;
        }
        return;
    }
    let (watches, want_brief) = {
        let p = ctx.pulse.lock().await;
        let today = pulse::local_date_info().map(|d| d.0);
        (
            p.watches.clone(),
            p.watches.brief && today != p.last_brief_date,
        )
    };
    let result =
        match tokio::task::spawn_blocking(move || dots::scan(watches, want_brief, forced)).await {
            Ok(mut scan) => {
                if let Some(repo) = &ctx.release_repo {
                    scan.set_release(dots::fetch_release(repo).await);
                }
                save_pulse(&ctx, |p| {
                    if p.enabled || forced {
                        dots::apply(p, scan, due, forced);
                    }
                })
                .await
            }
            Err(e) => Err(e.into()),
        };
    let first_failure = !ctx.dots_run_failed.swap(result.is_err(), Ordering::Relaxed);
    ctx.proactive_running.store(false, Ordering::SeqCst);
    if let Err(e) = result {
        eprintln!("tg-bridge: Ciel Dots check could not finish: {e}");
        if forced || first_failure {
            let _ = ctx
                .tg
                .send_message(
                    ctx.allowed_id,
                    &format!(
                        "Ciel Dots could not finish the check.{}",
                        dots::timing(due, now_unix())
                    ),
                    !forced,
                )
                .await;
        }
    }
}

async fn deliver_dot(ctx: &AppContext) -> Result<bool> {
    let (id, delivery) = {
        let mut state = ctx.pulse.lock().await;
        let Some((id, delivery)) = state.dots.next_pending() else {
            return Ok(false);
        };
        let mut next = state.clone();
        // Persist before making a request: a crash must not cause duplicates.
        next.dots.outbox.get_mut(&id).unwrap().state = DeliveryState::Uncertain;
        next.save(&ctx.pulse_path)?;
        *state = next;
        (id, delivery)
    };
    let button = |text: &str, action: &str| InlineKeyboardButton {
        text: text.into(),
        callback_data: format!("{action}:{id}"),
    };
    let mut rows = vec![vec![
        button("💬 Reply here", "reply"),
        button("🆕 New chat", "replynew"),
    ]];
    match delivery.kind {
        Kind::Incident(_) => rows.push(vec![
            button("⏰ Snooze 30m", "dotsnooze"),
            button("Dismiss", "dotdismiss"),
        ]),
        Kind::Reminder(_) => rows.push(vec![
            button("⏰ Snooze 30m", "snooze:30m"),
            button("⏰ Snooze 2h", "snooze:2h"),
        ]),
        _ => {}
    }
    let keyboard = InlineKeyboardMarkup {
        inline_keyboard: rows,
    };
    match ctx
        .tg
        .send_dot(
            ctx.allowed_id,
            &delivery.text,
            delivery.silent,
            &keyboard,
            matches!(delivery.kind, Kind::Background),
        )
        .await
    {
        Ok(message_id) => {
            save_pulse(ctx, |p| {
                p.dots.outbox.remove(&id);
                if let Kind::Reminder(note) = delivery.kind {
                    p.dots.reminder_notes.insert(id.clone(), note);
                }
                p.record_ping(id, &delivery.text, message_id);
            })
            .await?;
        }
        Err(e) => {
            if telegram::definitely_rejected(&e) {
                save_pulse(ctx, |p| {
                    if let Some(job) = p.dots.outbox.get_mut(&id) {
                        job.state = DeliveryState::Pending;
                        job.retry_at = now_unix() + 60;
                    }
                })
                .await?;
            }
            return Err(e);
        }
    }
    Ok(true)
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
    let mut last_pin: Option<String> = None;
    let mut interval = tokio::time::interval(Duration::from_secs(300));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        interval.tick().await;
        sync_limits_once(&ctx, &mut last_pin).await;
    }
}

async fn sync_limits_once(ctx: &Arc<AppContext>, last_pin: &mut Option<String>) {
    let Some(pinned_text) = limits::read_pinned_limits_text() else {
        return;
    };

    if last_pin.as_deref() == Some(pinned_text.as_str()) {
        return;
    }

    let existing_id = { ctx.state.lock().await.limits_pin_message_id };

    if let Some(msg_id) = existing_id {
        match ctx
            .tg
            .edit_plain_message_text(ctx.allowed_id, msg_id, &pinned_text)
            .await
        {
            Ok(()) => {
                *last_pin = Some(pinned_text);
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
        .send_message_returning_id(ctx.allowed_id, &pinned_text, true)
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
            *last_pin = Some(pinned_text);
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

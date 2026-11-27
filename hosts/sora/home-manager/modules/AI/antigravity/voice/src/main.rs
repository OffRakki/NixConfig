//! `agy-voice`: local CPU-pinned Rust voice HUD overlay & TUI (Silero VAD +
//! Whisper.cpp + Kokoro-82M) delegating directly to Antigravity CLI over `agy acp`.

mod acp;
mod audio;
mod models;
mod overlay;
mod pi;
mod sherpa;
mod speech;
mod stt;
mod tui;

use acp::{
    AcpClient, AcpEvent, BackendConfigState, HistoryRole, PermissionOption, PermissionRequest,
    SessionSummary,
};
use anyhow::{Context, Result};
use audio::{
    CAPTURE_SAMPLE_RATE, MicCapture, SampleRing, VAD_WINDOW_SAMPLES, frame_rms,
    play_pcm_interruptible,
};
use clap::{Parser, ValueEnum};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use models::{FavoritesStore, resolve_models, setup_models, setup_models_with_progress};
use overlay::OverlayAction;
use pi::PiClient;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use sherpa::{KokoroTts, SileroVad, VadOptions};
use speech::{SentenceStream, looks_portuguese};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};
use stt::WhisperStt;
use tui::{AgentStatus, AppState, MicMode, ModalState, Role, RouterBackend};

#[derive(Clone, Copy, ValueEnum)]
enum CliMode {
    Vad,
    Ptt,
}

#[derive(Clone, Copy, ValueEnum)]
enum CliBackend {
    Agy,
    Pi,
}

#[derive(Parser)]
#[command(
    name = "agy-voice",
    version,
    about = "Local voice Wayland HUD overlay & TUI for Antigravity CLI (Silero VAD, Whisper.cpp, Kokoro-82M)"
)]
struct Cli {
    /// Download required local models (Silero VAD, Kokoro-82M int8, Whisper small-q5_1) and exit
    #[arg(long)]
    setup_models: bool,

    /// Run the classic Ratatui terminal UI instead of the Quickshell Wayland HUD overlay
    #[arg(long)]
    tui: bool,

    /// Internal headless JSON-lines engine spawned by the Quickshell overlay
    #[arg(long, hide = true)]
    engine: bool,

    /// Keep the Quickshell overlay process attached in the foreground
    #[arg(long)]
    foreground: bool,

    /// Stop any running Quickshell voice overlay instance and exit
    #[arg(long)]
    stop: bool,

    /// Toggle the expanded transcript & prompt drawer on the voice overlay
    #[arg(long)]
    drawer: bool,

    /// Global Push-to-Talk / interrupt key-down trigger
    #[arg(long)]
    ptt_press: bool,

    /// Global Push-to-Talk key-up trigger
    #[arg(long)]
    ptt_release: bool,

    /// Initial agent backend to route prompts to (switchable live with `r`)
    #[arg(long, value_enum, default_value_t = CliBackend::Agy)]
    backend: CliBackend,

    /// Initial microphone trigger mode (hybrid: switchable anytime with `v` or `Space`)
    #[arg(long, value_enum, default_value_t = CliMode::Vad)]
    mode: CliMode,

    /// Keep VAD active while TTS speaks for hands-free barge-in (use headphones)
    #[arg(long)]
    duplex: bool,

    /// Silero VAD speech probability threshold (lower = faster/more sensitive pickup)
    #[arg(long, default_value_t = 0.30)]
    vad_threshold: f32,

    /// Milliseconds of pre-speech audio prepended before VAD triggers (prevents clipped starts)
    #[arg(long, default_value_t = 350)]
    vad_preroll_ms: u32,

    /// Milliseconds of silence required before VAD ends an utterance (allows mid-sentence pauses)
    #[arg(long, default_value_t = 2200)]
    vad_silence_ms: u32,

    /// Prompt interactively for tool permissions instead of auto-approving like agy's default config
    #[arg(long)]
    ask_permissions: bool,

    /// CPU thread cap shared by Whisper and Kokoro (keeps gaming FPS smooth, 0 VRAM)
    #[arg(long, default_value_t = 4)]
    threads: usize,

    /// Whisper language (`auto`, `pt`, `en`)
    #[arg(long, default_value = "auto")]
    lang: String,

    /// Kokoro speaker ID for English responses (3 = af_heart, 2 = af_bella, 7 = af_nova)
    #[arg(long, default_value_t = 3)]
    speaker_en: i32,

    /// Kokoro speaker ID for Brazilian Portuguese responses (42 = pf_dora, 43 = pm_alex)
    #[arg(long, default_value_t = 42)]
    speaker_pt: i32,

    /// TTS playback speed multiplier (0.5 - 2.0)
    #[arg(long, default_value_t = 1.0)]
    speed: f32,

    /// Disable TTS audio playback (STT + TUI only)
    #[arg(long)]
    no_tts: bool,

    /// Max spoken characters per turn before summarizing to screen (0 = unlimited)
    #[arg(long, default_value_t = 800)]
    max_spoken_chars: usize,

    /// Antigravity model slug via ACP (defaults to Gemini 4 Neon Medium)
    #[arg(long, default_value = "gemini-4-neon-medium")]
    model: String,

    /// Reasoning effort / thinking level via ACP (`low`, `medium`, `high`, `xhigh`)
    #[arg(long, default_value = "medium")]
    effort: String,

    /// Workspace directory passed to `agy acp` (defaults to current directory)
    #[arg(long)]
    cwd: Option<PathBuf>,

    /// Explicit path to a Whisper GGML model file
    #[arg(long)]
    whisper_model: Option<PathBuf>,

    /// Explicit directory containing Kokoro ONNX files
    #[arg(long)]
    kokoro_dir: Option<PathBuf>,

    /// Explicit path to `silero_vad.onnx`
    #[arg(long)]
    vad_model: Option<PathBuf>,
}

impl Cli {
    fn to_engine_args(&self, cwd: &Path) -> Vec<String> {
        let mut args = vec![
            "--engine".to_string(),
            "--backend".to_string(),
            match self.backend {
                CliBackend::Agy => "agy".to_string(),
                CliBackend::Pi => "pi".to_string(),
            },
            "--mode".to_string(),
            match self.mode {
                CliMode::Vad => "vad".to_string(),
                CliMode::Ptt => "ptt".to_string(),
            },
            "--vad-threshold".to_string(),
            self.vad_threshold.to_string(),
            "--vad-preroll-ms".to_string(),
            self.vad_preroll_ms.to_string(),
            "--vad-silence-ms".to_string(),
            self.vad_silence_ms.to_string(),
            "--threads".to_string(),
            self.threads.to_string(),
            "--lang".to_string(),
            self.lang.clone(),
            "--speaker-en".to_string(),
            self.speaker_en.to_string(),
            "--speaker-pt".to_string(),
            self.speaker_pt.to_string(),
            "--speed".to_string(),
            self.speed.to_string(),
            "--max-spoken-chars".to_string(),
            self.max_spoken_chars.to_string(),
            "--model".to_string(),
            self.model.clone(),
            "--effort".to_string(),
            self.effort.clone(),
            "--cwd".to_string(),
            cwd.to_string_lossy().into_owned(),
        ];
        if self.duplex {
            args.push("--duplex".to_string());
        }
        if self.ask_permissions {
            args.push("--ask-permissions".to_string());
        }
        if self.no_tts {
            args.push("--no-tts".to_string());
        }
        if let Some(p) = &self.whisper_model {
            args.push("--whisper-model".to_string());
            args.push(p.to_string_lossy().into_owned());
        }
        if let Some(p) = &self.kokoro_dir {
            args.push("--kokoro-dir".to_string());
            args.push(p.to_string_lossy().into_owned());
        }
        if let Some(p) = &self.vad_model {
            args.push("--vad-model".to_string());
            args.push(p.to_string_lossy().into_owned());
        }
        args
    }
}

pub(crate) enum AppEvent {
    MicRms(f32),
    VadSpeechStart,
    VadSpeechEnd,
    Transcribed(String),
    SttEmpty,
    SttError(String),
    TtsStarted,
    TtsFinished,
    TtsError(String),
    Backend(RouterBackend, AcpEvent),
    EngineCmd(overlay::EngineCommand),
    StdinClosed,
}

pub(crate) struct BackendRouter {
    active: RouterBackend,
    agy: Option<AcpClient>,
    pi: Option<PiClient>,
    agy_model: String,
    pi_model: String,
    agy_config: BackendConfigState,
    pi_config: BackendConfigState,
    agy_usage: (u64, u64),
    pi_usage: (u64, u64),
    agy_session_id: String,
    pi_session_id: String,
    agy_session_title: String,
    pi_session_title: String,
    agy_sessions: Vec<SessionSummary>,
    pi_sessions: Vec<SessionSummary>,
    favorites: FavoritesStore,
    cwd: PathBuf,
    agy_model_arg: String,
    agy_effort_arg: String,
    skip_permissions: bool,
    app_tx: mpsc::Sender<AppEvent>,
}

impl BackendRouter {
    fn new(
        initial: RouterBackend,
        cwd: PathBuf,
        agy_model_arg: String,
        agy_effort_arg: String,
        skip_permissions: bool,
        app_tx: mpsc::Sender<AppEvent>,
    ) -> Result<Self> {
        let mut router = Self {
            active: initial,
            agy: None,
            pi: None,
            agy_model: agy_model_arg.clone(),
            pi_model: "pi rpc".to_string(),
            agy_config: BackendConfigState {
                model_label: agy_model_arg.clone(),
                ..BackendConfigState::default()
            },
            pi_config: BackendConfigState {
                model_label: "pi rpc".to_string(),
                ..BackendConfigState::default()
            },
            agy_usage: (0, 0),
            pi_usage: (0, 0),
            agy_session_id: String::new(),
            pi_session_id: String::new(),
            agy_session_title: "New voice session".to_string(),
            pi_session_title: "New Pi voice session".to_string(),
            agy_sessions: Vec::new(),
            pi_sessions: Vec::new(),
            favorites: FavoritesStore::load(),
            cwd,
            agy_model_arg,
            agy_effort_arg,
            skip_permissions,
            app_tx,
        };
        router.ensure_started(initial)?;
        Ok(router)
    }

    fn ensure_started(&mut self, target: RouterBackend) -> Result<()> {
        match target {
            RouterBackend::Agy if self.agy.is_none() => {
                let (tx, rx) = mpsc::channel::<AcpEvent>();
                let client = AcpClient::start(
                    &self.cwd,
                    Some(self.agy_model_arg.as_str()),
                    Some(self.agy_effort_arg.as_str()),
                    self.skip_permissions,
                    tx,
                )?;
                let app_tx = self.app_tx.clone();
                thread::spawn(move || {
                    while let Ok(ev) = rx.recv() {
                        if app_tx
                            .send(AppEvent::Backend(RouterBackend::Agy, ev))
                            .is_err()
                        {
                            break;
                        }
                    }
                });
                self.agy = Some(client);
            }
            RouterBackend::Pi if self.pi.is_none() => {
                let (tx, rx) = mpsc::channel::<AcpEvent>();
                let client = PiClient::start(&self.cwd, tx)?;
                let app_tx = self.app_tx.clone();
                thread::spawn(move || {
                    while let Ok(ev) = rx.recv() {
                        if app_tx
                            .send(AppEvent::Backend(RouterBackend::Pi, ev))
                            .is_err()
                        {
                            break;
                        }
                    }
                });
                self.pi = Some(client);
            }
            _ => {}
        }
        Ok(())
    }

    fn switch_to(&mut self, target: RouterBackend) -> Result<()> {
        self.ensure_started(target)?;
        self.active = target;
        Ok(())
    }

    fn active_model_label(&self) -> String {
        match self.active {
            RouterBackend::Agy => self.agy_model.clone(),
            RouterBackend::Pi => self.pi_model.clone(),
        }
    }

    fn active_config(&self) -> &BackendConfigState {
        match self.active {
            RouterBackend::Agy => &self.agy_config,
            RouterBackend::Pi => &self.pi_config,
        }
    }

    fn active_usage(&self) -> (u64, u64) {
        match self.active {
            RouterBackend::Agy => self.agy_usage,
            RouterBackend::Pi => self.pi_usage,
        }
    }

    fn record_model(&mut self, backend: RouterBackend, model: String) {
        match backend {
            RouterBackend::Agy => self.agy_model = model,
            RouterBackend::Pi => self.pi_model = model,
        }
    }

    fn record_config(&mut self, backend: RouterBackend, cfg: BackendConfigState) {
        if !cfg.model_label.is_empty() {
            self.record_model(backend, cfg.model_label.clone());
        }
        match backend {
            RouterBackend::Agy => self.agy_config = cfg,
            RouterBackend::Pi => self.pi_config = cfg,
        }
    }

    fn record_usage(&mut self, backend: RouterBackend, used: u64, size: u64) {
        match backend {
            RouterBackend::Agy => self.agy_usage = (used, size),
            RouterBackend::Pi => self.pi_usage = (used, size),
        }
    }

    pub(crate) fn active_session_id(&self) -> &str {
        match self.active {
            RouterBackend::Agy => &self.agy_session_id,
            RouterBackend::Pi => &self.pi_session_id,
        }
    }

    pub(crate) fn active_session_title(&self) -> &str {
        match self.active {
            RouterBackend::Agy => &self.agy_session_title,
            RouterBackend::Pi => &self.pi_session_title,
        }
    }

    pub(crate) fn active_sessions(&self) -> &[SessionSummary] {
        match self.active {
            RouterBackend::Agy => &self.agy_sessions,
            RouterBackend::Pi => &self.pi_sessions,
        }
    }

    pub(crate) fn record_sessions(
        &mut self,
        backend: RouterBackend,
        mut list: Vec<SessionSummary>,
    ) {
        let is_pi = backend == RouterBackend::Pi;
        for item in &mut list {
            item.favorite = self.favorites.is_favorite(is_pi, &item.id);
        }
        let active_id = match backend {
            RouterBackend::Agy => &self.agy_session_id,
            RouterBackend::Pi => &self.pi_session_id,
        };
        if let Some(found) = list.iter().find(|s| s.id == *active_id) {
            match backend {
                RouterBackend::Agy => self.agy_session_title = found.title.clone(),
                RouterBackend::Pi => self.pi_session_title = found.title.clone(),
            }
        }
        match backend {
            RouterBackend::Agy => self.agy_sessions = list,
            RouterBackend::Pi => self.pi_sessions = list,
        }
    }

    pub(crate) fn record_session_switched(
        &mut self,
        backend: RouterBackend,
        session_id: String,
        title: Option<String>,
    ) -> String {
        let resolved = title
            .or_else(|| {
                let list = match backend {
                    RouterBackend::Agy => &self.agy_sessions,
                    RouterBackend::Pi => &self.pi_sessions,
                };
                list.iter()
                    .find(|s| s.id == session_id)
                    .map(|s| s.title.clone())
            })
            .unwrap_or_else(|| match backend {
                RouterBackend::Agy => "Resumed session".to_string(),
                RouterBackend::Pi => "Resumed Pi session".to_string(),
            });
        match backend {
            RouterBackend::Agy => {
                self.agy_session_id = session_id;
                self.agy_session_title = resolved.clone();
                self.agy_usage.0 = 0;
            }
            RouterBackend::Pi => {
                self.pi_session_id = session_id;
                self.pi_session_title = resolved.clone();
                self.pi_usage.0 = 0;
            }
        }
        resolved
    }

    pub(crate) fn record_session_title(&mut self, backend: RouterBackend, title: String) {
        match backend {
            RouterBackend::Agy => {
                self.agy_session_title = title.clone();
                if let Some(s) = self
                    .agy_sessions
                    .iter_mut()
                    .find(|s| s.id == self.agy_session_id)
                {
                    s.title = title;
                }
            }
            RouterBackend::Pi => {
                self.pi_session_title = title.clone();
                if let Some(s) = self
                    .pi_sessions
                    .iter_mut()
                    .find(|s| s.id == self.pi_session_id)
                {
                    s.title = title;
                }
            }
        }
    }

    pub(crate) fn refresh_sessions(&self) -> Result<()> {
        match self.active {
            RouterBackend::Agy => self
                .agy
                .as_ref()
                .context("agy backend not connected")?
                .refresh_sessions(),
            RouterBackend::Pi => self
                .pi
                .as_ref()
                .context("pi backend not connected")?
                .refresh_sessions(),
        }
    }

    pub(crate) fn resume_session(&self, id: &str) -> Result<()> {
        if id == "__new__" {
            return match self.active {
                RouterBackend::Agy => self
                    .agy
                    .as_ref()
                    .context("agy backend not connected")?
                    .new_session(),
                RouterBackend::Pi => self
                    .pi
                    .as_ref()
                    .context("pi backend not connected")?
                    .new_session(),
            };
        }
        match self.active {
            RouterBackend::Agy => self
                .agy
                .as_ref()
                .context("agy backend not connected")?
                .resume_session(id),
            RouterBackend::Pi => self
                .pi
                .as_ref()
                .context("pi backend not connected")?
                .resume_session(id),
        }
    }

    pub(crate) fn toggle_favorite(&mut self, id: &str) -> bool {
        let is_pi = self.active == RouterBackend::Pi;
        let now_fav = self.favorites.toggle(is_pi, id);
        let list = match self.active {
            RouterBackend::Agy => &mut self.agy_sessions,
            RouterBackend::Pi => &mut self.pi_sessions,
        };
        if let Some(item) = list.iter_mut().find(|s| s.id == id) {
            item.favorite = now_fav;
        }
        now_fav
    }

    fn set_model(&self, model_id: &str) -> Result<()> {
        match self.active {
            RouterBackend::Agy => self
                .agy
                .as_ref()
                .context("agy backend not connected")?
                .set_model(model_id),
            RouterBackend::Pi => self
                .pi
                .as_ref()
                .context("pi backend not connected")?
                .set_model(model_id),
        }
    }

    fn set_thinking(&self, level: &str) -> Result<()> {
        match self.active {
            RouterBackend::Agy => self
                .agy
                .as_ref()
                .context("agy backend not connected")?
                .set_thinking(level),
            RouterBackend::Pi => self
                .pi
                .as_ref()
                .context("pi backend not connected")?
                .set_thinking(level),
        }
    }

    fn cycle_model(&self) -> Result<Option<String>> {
        let cfg = self.active_config();
        if cfg.available_models.is_empty() {
            return Ok(None);
        }
        let cur = cfg
            .available_models
            .iter()
            .position(|o| o.id == cfg.model_id)
            .unwrap_or(0);
        let next = &cfg.available_models[(cur + 1) % cfg.available_models.len()];
        let next_id = next.id.clone();
        let next_label = next.label.clone();
        self.set_model(&next_id)?;
        Ok(Some(next_label))
    }

    fn cycle_thinking(&self) -> Result<Option<String>> {
        let cfg = self.active_config();
        if cfg.available_thinking.is_empty() {
            return Ok(None);
        }
        let cur = cfg
            .available_thinking
            .iter()
            .position(|o| o.id == cfg.thinking_id)
            .unwrap_or(0);
        let next = &cfg.available_thinking[(cur + 1) % cfg.available_thinking.len()];
        let next_id = next.id.clone();
        let next_label = next.label.clone();
        self.set_thinking(&next_id)?;
        Ok(Some(next_label))
    }

    fn send_prompt(&self, text: &str) -> Result<()> {
        match self.active {
            RouterBackend::Agy => self
                .agy
                .as_ref()
                .context("agy backend not connected")?
                .send_prompt(text),
            RouterBackend::Pi => self
                .pi
                .as_ref()
                .context("pi backend not connected")?
                .send_prompt(text),
        }
    }

    fn cancel(&self) -> Result<()> {
        match self.active {
            RouterBackend::Agy => {
                if let Some(c) = &self.agy {
                    c.cancel()?;
                }
            }
            RouterBackend::Pi => {
                if let Some(c) = &self.pi {
                    c.cancel()?;
                }
            }
        }
        Ok(())
    }

    fn reply_modal(&self, rpc_id: serde_json::Value, option_id: Option<&str>) -> Result<()> {
        match self.active {
            RouterBackend::Agy => self
                .agy
                .as_ref()
                .context("agy backend not connected")?
                .reply_permission(rpc_id, option_id),
            RouterBackend::Pi => self
                .pi
                .as_ref()
                .context("pi backend not connected")?
                .reply_ui(rpc_id, option_id),
        }
    }
}

pub(crate) enum TtsCommand {
    Speak(String),
    Shutdown,
}

pub(crate) struct MicControl {
    pub(crate) mode: Mutex<MicMode>,
    pub(crate) muted: AtomicBool,
    pub(crate) ptt_active: AtomicBool,
    pub(crate) ptt_discard: AtomicBool,
    pub(crate) is_speaking: AtomicBool,
    pub(crate) duplex: AtomicBool,
    pub(crate) shutdown: AtomicBool,
}

pub(crate) struct VoiceRuntime {
    pub(crate) initial_backend: RouterBackend,
    pub(crate) initial_mode: MicMode,
    pub(crate) duplex: bool,
    pub(crate) router: BackendRouter,
    pub(crate) mic_ctrl: Arc<MicControl>,
    pub(crate) tts_cancel: Arc<AtomicBool>,
    pub(crate) tts_tx: mpsc::Sender<TtsCommand>,
    pub(crate) stt_tx: mpsc::Sender<Vec<f32>>,
    pub(crate) app_tx: mpsc::Sender<AppEvent>,
    pub(crate) app_rx: mpsc::Receiver<AppEvent>,
    mic_handle: thread::JoinHandle<()>,
    stt_handle: thread::JoinHandle<()>,
    tts_handle: thread::JoinHandle<()>,
}

impl VoiceRuntime {
    fn start(cli: &Cli, cwd: PathBuf, emit_boot: bool) -> Result<Self> {
        let initial_backend = match cli.backend {
            CliBackend::Agy => RouterBackend::Agy,
            CliBackend::Pi => RouterBackend::Pi,
        };
        let initial_mode = match cli.mode {
            CliMode::Vad => MicMode::Vad,
            CliMode::Ptt => MicMode::Ptt,
        };

        let notify = |msg: &str| {
            if emit_boot {
                overlay::emit_boot_notice(initial_backend, initial_mode, cli.duplex, msg);
            } else {
                eprintln!("{msg}");
            }
        };

        let bundle = match resolve_models(
            cli.whisper_model.as_deref(),
            cli.kokoro_dir.as_deref(),
            cli.vad_model.as_deref(),
        ) {
            Ok(b) => b,
            Err(err) if cli.kokoro_dir.is_none() && cli.vad_model.is_none() => {
                notify("Local voice models missing — running automatic first-time download…");
                match setup_models_with_progress(cli.whisper_model.as_deref(), &notify) {
                    Ok(b) => b,
                    Err(dl_err) => {
                        notify(&format!("Model download failed: {dl_err} ( was: {err} )"));
                        return Err(dl_err);
                    }
                }
            }
            Err(err) => {
                notify(&format!("{err}"));
                return Err(err);
            }
        };

        notify("Loading Silero VAD…");
        let vad_opts = VadOptions {
            threshold: cli.vad_threshold.clamp(0.05, 0.95),
            min_silence_duration: (cli.vad_silence_ms.clamp(250, 5000) as f32) / 1000.0,
            ..VadOptions::default()
        };
        let vad = SileroVad::new(&bundle.vad_model, &vad_opts)?;

        notify(&format!(
            "Warming Whisper STT (CPU, {} threads)…",
            cli.threads
        ));
        let stt = Arc::new(WhisperStt::start(
            &bundle.whisper_model,
            cli.threads,
            &cli.lang,
        )?);

        let tts_engine = if cli.no_tts {
            None
        } else {
            notify(&format!("Loading Kokoro-82M TTS (CPU, {} threads)…", cli.threads));
            Some(KokoroTts::new(&bundle.kokoro, cli.threads as i32, "en")?)
        };

        let (app_tx, app_rx) = mpsc::channel::<AppEvent>();

        match initial_backend {
            RouterBackend::Agy => notify(&format!(
                "Connecting to `agy acp` ({}, effort={})…",
                cli.model, cli.effort
            )),
            RouterBackend::Pi => notify("Connecting to `pi --mode rpc`…"),
        }
        let router = BackendRouter::new(
            initial_backend,
            cwd,
            cli.model.clone(),
            cli.effort.clone(),
            !cli.ask_permissions,
            app_tx.clone(),
        )?;

        let mic_ctrl = Arc::new(MicControl {
            mode: Mutex::new(initial_mode),
            muted: AtomicBool::new(false),
            ptt_active: AtomicBool::new(false),
            ptt_discard: AtomicBool::new(false),
            is_speaking: AtomicBool::new(false),
            duplex: AtomicBool::new(cli.duplex),
            shutdown: AtomicBool::new(false),
        });

        let tts_cancel = Arc::new(AtomicBool::new(false));
        let (tts_tx, tts_rx) = mpsc::channel::<TtsCommand>();
        let tts_handle = spawn_tts_worker(
            tts_engine,
            bundle.kokoro.clone(),
            cli.threads as i32,
            tts_rx,
            Arc::clone(&tts_cancel),
            Arc::clone(&mic_ctrl),
            app_tx.clone(),
            cli.speaker_en,
            cli.speaker_pt,
            cli.speed,
        );

        let (stt_tx, stt_rx) = mpsc::channel::<Vec<f32>>();
        let stt_handle = spawn_stt_worker(Arc::clone(&stt), stt_rx, app_tx.clone());

        let preroll_samples = ((cli.vad_preroll_ms as usize) * CAPTURE_SAMPLE_RATE as usize) / 1000;
        let mic_handle = spawn_mic_worker(
            vad,
            Arc::clone(&mic_ctrl),
            Arc::clone(&tts_cancel),
            preroll_samples,
            stt_tx.clone(),
            app_tx.clone(),
        );

        Ok(Self {
            initial_backend,
            initial_mode,
            duplex: cli.duplex,
            router,
            mic_ctrl,
            tts_cancel,
            tts_tx,
            stt_tx,
            app_tx,
            app_rx,
            mic_handle,
            stt_handle,
            tts_handle,
        })
    }

    pub(crate) fn shutdown(self) {
        self.mic_ctrl.shutdown.store(true, Ordering::Relaxed);
        self.tts_cancel.store(true, Ordering::Relaxed);
        let _ = self.tts_tx.send(TtsCommand::Shutdown);
        drop(self.stt_tx);
        drop(self.router);
        let _ = self.mic_handle.join();
        let _ = self.stt_handle.join();
        let _ = self.tts_handle.join();
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    if cli.setup_models {
        let bundle = setup_models(cli.whisper_model.as_deref())?;
        println!("Models ready:");
        println!("  VAD:     {}", bundle.vad_model.display());
        println!("  Whisper: {}", bundle.whisper_model.display());
        println!("  Kokoro:  {}", bundle.kokoro.model.display());
        return Ok(());
    }

    let cwd = match &cli.cwd {
        Some(p) => p.clone(),
        None => std::env::current_dir().context("failed to read current directory")?,
    };

    if !cli.tui && !cli.engine {
        let action = if cli.stop {
            OverlayAction::Stop
        } else if cli.ptt_release {
            OverlayAction::PttRelease
        } else if cli.ptt_press {
            OverlayAction::PttPress
        } else if cli.drawer {
            OverlayAction::ToggleDrawer
        } else {
            OverlayAction::Toggle
        };
        let engine_args = cli.to_engine_args(&cwd);
        return overlay::run_overlay_cli(action, cli.foreground, &engine_args);
    }

    if cli.engine {
        let rt = VoiceRuntime::start(&cli, cwd, true)?;
        return overlay::run_engine(rt, cli.max_spoken_chars);
    }

    let mut rt = VoiceRuntime::start(&cli, cwd, false)?;

    // Install panic hook so terminal always restores cleanly.
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen);
        prev_hook(info);
    }));

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;

    let mut state = AppState::new(rt.initial_backend, rt.initial_mode, rt.duplex);
    let mut sentences = SentenceStream::new(cli.max_spoken_chars);
    let mut turn_active = false;
    let mut active_tools: std::collections::HashSet<String> = std::collections::HashSet::new();

    let run_result = (|| -> Result<()> {
        loop {
            // Drain all pending background events before redraw.
            while let Ok(ev) = rt.app_rx.try_recv() {
                match ev {
                    AppEvent::EngineCmd(_) | AppEvent::StdinClosed => {}
                    AppEvent::MicRms(rms) => {
                        state.rms = rms;
                    }
                    AppEvent::VadSpeechStart => {
                        if !turn_active {
                            state.status = AgentStatus::HearingSpeech;
                        }
                    }
                    AppEvent::VadSpeechEnd => {
                        if !turn_active {
                            state.status = AgentStatus::Transcribing;
                        }
                    }
                    AppEvent::Transcribed(text) => {
                        state.notice = None;
                        if turn_active {
                            state.push_entry(
                                Role::System,
                                format!("Queued skipped while agent busy: {text}"),
                            );
                        } else {
                            submit_prompt(
                                &text,
                                &rt.router,
                                &mut state,
                                &mut sentences,
                                &rt.tts_cancel,
                                &mut turn_active,
                            );
                        }
                    }
                    AppEvent::SttEmpty => {
                        if !turn_active {
                            state.status = idle_status(&state);
                        }
                    }
                    AppEvent::SttError(e) => {
                        state.notice = Some(format!("STT error: {e}"));
                        if !turn_active {
                            state.status = idle_status(&state);
                        }
                    }
                    AppEvent::TtsStarted => {
                        state.status = AgentStatus::Speaking;
                    }
                    AppEvent::TtsFinished => {
                        if !turn_active {
                            state.status = idle_status(&state);
                        }
                    }
                    AppEvent::TtsError(e) => {
                        state.notice = Some(format!("TTS error: {e}"));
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
                                state.status = idle_status(&state);
                            }
                            state.push_entry(
                                Role::System,
                                format!("Connected to {} (session {session_id})", source.label()),
                            );
                        }
                        AcpEvent::ConfigUpdate(cfg) => {
                            if source == state.router {
                                if !cfg.model_label.is_empty() {
                                    state.model_label = cfg.model_label.clone();
                                }
                                state.thinking_label = cfg.thinking_label.clone();
                            }
                            rt.router.record_config(source, cfg);
                        }
                        AcpEvent::SessionsList(list) => {
                            rt.router.record_sessions(source, list);
                            if source == state.router {
                                state.session_title =
                                    rt.router.active_session_title().to_string();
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
                                state.status = idle_status(&state);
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
                                state.push_history(mapped, text, merge_prev);
                            }
                        }
                        AcpEvent::TextDelta(delta) => {
                            if source != state.router {
                                continue;
                            }
                            state.append_assistant_delta(&delta);
                            // Stay quiet while tools are actively executing; speak clean
                            // conversational responses once tool work settles.
                            if active_tools.is_empty() {
                                for sentence in sentences.push_delta(&delta) {
                                    let _ = rt.tts_tx.send(TtsCommand::Speak(sentence));
                                }
                            }
                        }
                        AcpEvent::Thinking => {
                            if source == state.router
                                && !rt.mic_ctrl.is_speaking.load(Ordering::Relaxed)
                            {
                                state.status = AgentStatus::Thinking;
                            }
                        }
                        AcpEvent::ToolCall { id, title, status } => {
                            if source != state.router {
                                continue;
                            }
                            let is_done = matches!(
                                status.as_str(),
                                "completed" | "done" | "failed" | "error" | "cancelled"
                            );
                            if !id.is_empty() {
                                if is_done {
                                    active_tools.remove(&id);
                                } else {
                                    // Clear half-buffered pre-tool chatter so Ciel stays
                                    // quiet while running commands/edits.
                                    sentences.clear();
                                    active_tools.insert(id.clone());
                                }
                            }
                            state.upsert_tool_call(id, title, status);
                        }
                        AcpEvent::Usage { used, size } => {
                            rt.router.record_usage(source, used, size);
                            if source == state.router {
                                state.tokens_used = used;
                                state.tokens_limit = size;
                            }
                        }
                        AcpEvent::Title(title) => {
                            rt.router.record_session_title(source, title.clone());
                            if source == state.router {
                                state.session_title = title;
                            }
                        }
                        AcpEvent::PermissionRequest(req) => {
                            if source != state.router {
                                continue;
                            }
                            let spoken = format!("Selection requested: {}", req.title);
                            let _ = rt.tts_tx.send(TtsCommand::Speak(spoken));
                            state.modal = Some(ModalState {
                                request: req,
                                selected: 0,
                            });
                        }
                        AcpEvent::TurnComplete { stop_reason, error } => {
                            if source != state.router {
                                continue;
                            }
                            turn_active = false;
                            active_tools.clear();
                            state.streaming_assistant = None;
                            for tail in sentences.flush() {
                                let _ = rt.tts_tx.send(TtsCommand::Speak(tail));
                            }
                            if let Some(err) = error {
                                state.push_entry(Role::System, format!("Error: {err}"));
                            } else if stop_reason == "cancelled" {
                                state.push_entry(Role::System, "Turn cancelled.");
                            }
                            if !rt.mic_ctrl.is_speaking.load(Ordering::Relaxed) {
                                state.status = idle_status(&state);
                            }
                        }
                        AcpEvent::Error(e) => {
                            state.notice = Some(format!("[{}] {e}", source.label()));
                        }
                        AcpEvent::Disconnected => {
                            state.push_entry(
                                Role::System,
                                format!("{} backend disconnected.", source.label()),
                            );
                            if source == state.router {
                                turn_active = false;
                                state.status = AgentStatus::Muted;
                            }
                        }
                    },
                }
            }

            terminal.draw(|f| tui::render(f, &state))?;

            if event::poll(Duration::from_millis(33))?
                && let Event::Key(key) = event::read()?
                && key.kind == KeyEventKind::Press
                && handle_key(
                    key,
                    &mut state,
                    &rt.mic_ctrl,
                    &mut rt.router,
                    &mut sentences,
                    &rt.tts_cancel,
                    &mut turn_active,
                )
            {
                break;
            }
        }
        Ok(())
    })();

    let _ = disable_raw_mode();
    let _ = execute!(terminal.backend_mut(), LeaveAlternateScreen);
    let _ = terminal.show_cursor();

    rt.shutdown();

    run_result
}

pub(crate) fn idle_status(state: &AppState) -> AgentStatus {
    if state.muted {
        AgentStatus::Muted
    } else if state.ptt_active {
        AgentStatus::RecordingPtt
    } else {
        AgentStatus::Listening
    }
}

pub(crate) fn submit_prompt(
    text: &str,
    router: &BackendRouter,
    state: &mut AppState,
    sentences: &mut SentenceStream,
    tts_cancel: &Arc<AtomicBool>,
    turn_active: &mut bool,
) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    tts_cancel.store(false, Ordering::Relaxed);
    sentences.clear();
    state.push_entry(Role::User, trimmed);
    state.status = AgentStatus::Thinking;
    *turn_active = true;
    if let Err(e) = router.send_prompt(trimmed) {
        *turn_active = false;
        state.push_entry(Role::System, format!("Failed to send prompt: {e}"));
        state.status = idle_status(state);
    }
}

/// Returns `true` when the user requests exiting the app.
fn handle_key(
    key: KeyEvent,
    state: &mut AppState,
    mic_ctrl: &Arc<MicControl>,
    router: &mut BackendRouter,
    sentences: &mut SentenceStream,
    tts_cancel: &Arc<AtomicBool>,
    turn_active: &mut bool,
) -> bool {
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        return true;
    }

    // 1. Modal dialog takes priority over everything else.
    if let Some(modal) = &mut state.modal {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                if modal.selected > 0 {
                    modal.selected -= 1;
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if modal.selected + 1 < modal.request.options.len() {
                    modal.selected += 1;
                }
            }
            KeyCode::Enter => {
                if let Some(m) = state.modal.take() {
                    let chosen = m.request.options.get(m.selected);
                    let opt_id = chosen.map(|o| o.option_id.as_str());
                    let label = chosen.map(|o| o.name.as_str()).unwrap_or("cancelled");
                    apply_tui_modal_choice(router, state, m.request.rpc_id, opt_id, label);
                }
            }
            KeyCode::Char(c) if ('1'..='9').contains(&c) => {
                let idx = (c as usize) - ('1' as usize);
                if idx < modal.request.options.len()
                    && let Some(m) = state.modal.take()
                {
                    let opt = &m.request.options[idx];
                    apply_tui_modal_choice(
                        router,
                        state,
                        m.request.rpc_id,
                        Some(&opt.option_id),
                        &opt.name,
                    );
                }
            }
            KeyCode::Esc => {
                if let Some(m) = state.modal.take() {
                    apply_tui_modal_choice(router, state, m.request.rpc_id, None, "cancelled");
                }
            }
            _ => {}
        }
        return false;
    }

    // 2. Typing mode
    if state.typing {
        match key.code {
            KeyCode::Esc => {
                state.typing = false;
            }
            KeyCode::Enter => {
                let prompt = std::mem::take(&mut state.input_buf);
                state.typing = false;
                if !prompt.trim().is_empty() && !*turn_active {
                    submit_prompt(&prompt, router, state, sentences, tts_cancel, turn_active);
                }
            }
            KeyCode::Backspace => {
                state.input_buf.pop();
            }
            KeyCode::Char(c) => {
                state.input_buf.push(c);
            }
            _ => {}
        }
        return false;
    }

    // 3. Normal voice-control mode
    match key.code {
        KeyCode::Char('q') => return true,
        KeyCode::Char('i') => {
            state.typing = true;
        }
        KeyCode::Char('m') => {
            state.muted = !state.muted;
            mic_ctrl.muted.store(state.muted, Ordering::Relaxed);
            if !*turn_active && !mic_ctrl.is_speaking.load(Ordering::Relaxed) {
                state.status = idle_status(state);
            }
        }
        KeyCode::Char('d') => {
            state.duplex = !state.duplex;
            mic_ctrl.duplex.store(state.duplex, Ordering::Relaxed);
            state.notice = Some(if state.duplex {
                "Duplex barge-in ON (use headphones)".to_string()
            } else {
                "Duplex barge-in OFF (echo-safe)".to_string()
            });
        }
        KeyCode::Char('r') => {
            if *turn_active {
                state.notice = Some(
                    "Finish or Esc-cancel the active turn before switching router".to_string(),
                );
            } else {
                let target = state.router.other();
                match router.switch_to(target) {
                    Ok(()) => {
                        state.router = target;
                        state.model_label = router.active_model_label();
                        state.thinking_label = router.active_config().thinking_label.clone();
                        state.session_title = router.active_session_title().to_string();
                        let (used, size) = router.active_usage();
                        state.tokens_used = used;
                        state.tokens_limit = size;
                        state.notice = Some(format!("Routing prompts to [{}]", target.label()));
                        state.push_entry(
                            Role::System,
                            format!("Switched router -> [{}]", target.label()),
                        );
                    }
                    Err(e) => {
                        state.notice = Some(format!("Failed to start [{}]: {e}", target.label()));
                    }
                }
            }
        }
        KeyCode::Char('l') | KeyCode::Char('/') => {
            let _ = router.refresh_sessions();
            let sessions = router.active_sessions();
            let active_id = router.active_session_id().to_string();
            let mut options = vec![PermissionOption {
                option_id: "__new__".to_string(),
                name: "+ New voice session".to_string(),
            }];
            for fav in sessions.iter().filter(|s| s.favorite) {
                options.push(PermissionOption {
                    option_id: fav.id.clone(),
                    name: format!("★ {}", fav.title),
                });
            }
            for rec in sessions
                .iter()
                .filter(|s| !s.favorite && (!s.is_automated || s.id == active_id))
                .take(5)
            {
                options.push(PermissionOption {
                    option_id: rec.id.clone(),
                    name: rec.title.clone(),
                });
            }
            let selected = options
                .iter()
                .position(|o| o.option_id == active_id)
                .unwrap_or(0);
            state.modal = Some(ModalState {
                request: PermissionRequest {
                    rpc_id: serde_json::json!("__local_resume_session__"),
                    title: format!("Resume {} session (★ Favorites + Last 5)", state.router.label()),
                    kind: "resume".to_string(),
                    detail: None,
                    options,
                },
                selected,
            });
        }
        KeyCode::Char('f') => {
            let active_id = router.active_session_id().to_string();
            if active_id.is_empty() {
                state.notice = Some("No active session ID yet".to_string());
            } else {
                let fav = router.toggle_favorite(&active_id);
                state.notice = Some(if fav {
                    format!("★ Favorited session: {}", state.session_title)
                } else {
                    format!("Removed favorite: {}", state.session_title)
                });
            }
        }
        KeyCode::Char('o') => {
            if *turn_active {
                state.notice = Some("Cancel active turn before changing model".to_string());
            } else {
                let cfg = router.active_config().clone();
                if cfg.available_models.is_empty() {
                    state.notice = Some("No selectable models reported yet".to_string());
                } else {
                    let selected = cfg
                        .available_models
                        .iter()
                        .position(|o| o.id == cfg.model_id)
                        .unwrap_or(0);
                    let options = cfg
                        .available_models
                        .iter()
                        .map(|o| PermissionOption {
                            option_id: o.id.clone(),
                            name: if o.group.is_empty() {
                                o.label.clone()
                            } else {
                                format!("{} ({})", o.label, o.group)
                            },
                        })
                        .collect();
                    state.modal = Some(ModalState {
                        request: PermissionRequest {
                            rpc_id: serde_json::json!("__local_set_model__"),
                            title: format!("Select {} model", state.router.label()),
                            kind: "model".to_string(),
                            detail: None,
                            options,
                        },
                        selected,
                    });
                }
            }
        }
        KeyCode::Char('t') => {
            if *turn_active {
                state.notice = Some("Cancel active turn before changing thinking".to_string());
            } else {
                match router.cycle_thinking() {
                    Ok(Some(next)) => {
                        state.notice = Some(format!("Thinking level -> {next}"));
                    }
                    Ok(None) => {
                        state.notice =
                            Some("Current model has fixed thinking configuration".to_string());
                    }
                    Err(e) => {
                        state.notice = Some(format!("Failed to change thinking: {e}"));
                    }
                }
            }
        }
        KeyCode::Char('T') => {
            if *turn_active {
                state.notice = Some("Cancel active turn before changing thinking".to_string());
            } else {
                let cfg = router.active_config().clone();
                if cfg.available_thinking.is_empty() {
                    state.notice =
                        Some("Current model has fixed thinking configuration".to_string());
                } else {
                    let selected = cfg
                        .available_thinking
                        .iter()
                        .position(|o| o.id == cfg.thinking_id)
                        .unwrap_or(0);
                    let options = cfg
                        .available_thinking
                        .iter()
                        .map(|o| PermissionOption {
                            option_id: o.id.clone(),
                            name: o.label.clone(),
                        })
                        .collect();
                    state.modal = Some(ModalState {
                        request: PermissionRequest {
                            rpc_id: serde_json::json!("__local_set_thinking__"),
                            title: format!("Select {} thinking level", state.router.label()),
                            kind: "thinking".to_string(),
                            detail: None,
                            options,
                        },
                        selected,
                    });
                }
            }
        }
        KeyCode::Char('v') => {
            state.mic_mode = match state.mic_mode {
                MicMode::Vad => MicMode::Ptt,
                MicMode::Ptt => MicMode::Vad,
            };
            state.ptt_active = false;
            mic_ctrl.ptt_active.store(false, Ordering::Relaxed);
            *mic_ctrl.mode.lock().unwrap() = state.mic_mode;
            state.notice = Some(match state.mic_mode {
                MicMode::Vad => "Switched to hands-free Silero VAD mode".to_string(),
                MicMode::Ptt => {
                    "Switched to Push-to-Talk mode (press Space to start/stop)".to_string()
                }
            });
            if !*turn_active && !mic_ctrl.is_speaking.load(Ordering::Relaxed) {
                state.status = idle_status(state);
            }
        }
        KeyCode::Char(' ') => {
            // Cut TTS immediately and toggle Push-to-Talk capture (works even in hybrid VAD mode).
            tts_cancel.store(true, Ordering::Relaxed);
            state.ptt_active = !state.ptt_active;
            mic_ctrl
                .ptt_active
                .store(state.ptt_active, Ordering::Relaxed);
            if state.ptt_active {
                state.muted = false;
                mic_ctrl.muted.store(false, Ordering::Relaxed);
                state.status = AgentStatus::RecordingPtt;
            } else if !*turn_active {
                state.status = AgentStatus::Transcribing;
            }
        }
        KeyCode::Char('s') => {
            tts_cancel.store(true, Ordering::Relaxed);
            sentences.clear();
            if !*turn_active {
                state.status = idle_status(state);
            }
        }
        KeyCode::Esc => {
            tts_cancel.store(true, Ordering::Relaxed);
            sentences.clear();
            if *turn_active {
                let _ = router.cancel();
            }
            if state.ptt_active {
                mic_ctrl.ptt_discard.store(true, Ordering::Relaxed);
                state.ptt_active = false;
                mic_ctrl.ptt_active.store(false, Ordering::Relaxed);
            }
            state.status = idle_status(state);
        }
        KeyCode::Up | KeyCode::Char('k') => {
            state.scroll_from_bottom = state.scroll_from_bottom.saturating_add(2);
        }
        KeyCode::Down | KeyCode::Char('j') => {
            state.scroll_from_bottom = state.scroll_from_bottom.saturating_sub(2);
        }
        KeyCode::PageUp => {
            state.scroll_from_bottom = state.scroll_from_bottom.saturating_add(12);
        }
        KeyCode::PageDown => {
            state.scroll_from_bottom = state.scroll_from_bottom.saturating_sub(12);
        }
        _ => {}
    }
    false
}

fn apply_tui_modal_choice(
    router: &BackendRouter,
    state: &mut AppState,
    rpc_id: serde_json::Value,
    opt_id: Option<&str>,
    label: &str,
) {
    match rpc_id.as_str() {
        Some("__local_set_model__") => {
            if let Some(id) = opt_id {
                match router.set_model(id) {
                    Ok(()) => state.notice = Some(format!("Model -> {label}")),
                    Err(e) => state.notice = Some(format!("Failed to set model: {e}")),
                }
            }
        }
        Some("__local_set_thinking__") => {
            if let Some(id) = opt_id {
                match router.set_thinking(id) {
                    Ok(()) => state.notice = Some(format!("Thinking -> {label}")),
                    Err(e) => state.notice = Some(format!("Failed to set thinking: {e}")),
                }
            }
        }
        Some("__local_resume_session__") => {
            if let Some(id) = opt_id {
                match router.resume_session(id) {
                    Ok(()) => state.notice = Some(format!("Session -> {label}")),
                    Err(e) => state.notice = Some(format!("Failed to load session: {e}")),
                }
            }
        }
        _ => {
            let _ = router.reply_modal(rpc_id, opt_id);
            if opt_id.is_some() {
                state.push_entry(Role::System, format!("Selected: {label}"));
            } else {
                state.push_entry(Role::System, "Selection cancelled.");
            }
        }
    }
}

fn spawn_mic_worker(
    mut vad: SileroVad,
    ctrl: Arc<MicControl>,
    tts_cancel: Arc<AtomicBool>,
    preroll_samples: usize,
    stt_tx: mpsc::Sender<Vec<f32>>,
    app_tx: mpsc::Sender<AppEvent>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut capture = match MicCapture::start() {
            Ok(c) => c,
            Err(e) => {
                let _ = app_tx.send(AppEvent::SttError(format!("Mic capture failed: {e}")));
                return;
            }
        };

        let mut frame = vec![0.0f32; VAD_WINDOW_SAMPLES];
        // Retain up to 30 seconds of sample-indexed history so `seg.start` always
        // maps cleanly even for long utterances.
        let mut history = SampleRing::new(CAPTURE_SAMPLE_RATE as usize * 30);
        let mut ptt_buf: Vec<f32> = Vec::new();
        let mut was_ptt = false;
        let mut was_speech = false;
        let mut was_speaking = false;
        let mut echo_guard_until = Instant::now();

        while !ctrl.shutdown.load(Ordering::Relaxed) {
            if capture.read_frame(&mut frame).is_err() {
                break;
            }

            let rms = frame_rms(&frame);
            let _ = app_tx.send(AppEvent::MicRms(rms));

            let ptt_now = ctrl.ptt_active.load(Ordering::Relaxed);
            if ptt_now {
                if !was_ptt {
                    ptt_buf.clear();
                    vad.reset();
                    history.clear();
                    was_speech = false;
                    was_ptt = true;
                }
                ptt_buf.extend_from_slice(&frame);
                continue;
            } else if was_ptt {
                was_ptt = false;
                let discard = ctrl.ptt_discard.swap(false, Ordering::Relaxed);
                if discard {
                    ptt_buf.clear();
                } else if !ptt_buf.is_empty() {
                    let utterance = std::mem::take(&mut ptt_buf);
                    let _ = stt_tx.send(utterance);
                }
                continue;
            }

            if ctrl.muted.load(Ordering::Relaxed) {
                if was_speech {
                    vad.reset();
                    history.clear();
                    was_speech = false;
                }
                ptt_buf.clear();
                continue;
            }

            let mode = *ctrl.mode.lock().unwrap();
            if mode != MicMode::Vad {
                continue;
            }

            let speaking = ctrl.is_speaking.load(Ordering::Relaxed);
            let duplex = ctrl.duplex.load(Ordering::Relaxed);

            if speaking && !duplex {
                if !was_speaking {
                    vad.reset();
                    history.clear();
                    was_speech = false;
                    was_speaking = true;
                }
                continue;
            } else if was_speaking {
                was_speaking = false;
                echo_guard_until = Instant::now() + Duration::from_millis(280);
                vad.reset();
                history.clear();
                continue;
            }

            if Instant::now() < echo_guard_until {
                continue;
            }

            history.push_slice(&frame);
            vad.accept_waveform(&frame);
            let in_speech = vad.is_speech_detected();
            if in_speech && !was_speech {
                was_speech = true;
                if speaking && duplex {
                    // Cut TTS directly from the audio thread with zero UI-loop hop.
                    tts_cancel.store(true, Ordering::Relaxed);
                }
                let _ = app_tx.send(AppEvent::VadSpeechStart);
            }

            let segments = vad.pop_segments();
            if !segments.is_empty() {
                was_speech = false;
                let _ = app_tx.send(AppEvent::VadSpeechEnd);
                for seg in segments {
                    let mut full = history.preroll_before(seg.start, preroll_samples);
                    full.extend_from_slice(&seg.samples);
                    let _ = stt_tx.send(full);
                }
            }
        }
    })
}

fn spawn_stt_worker(
    stt: Arc<WhisperStt>,
    rx: mpsc::Receiver<Vec<f32>>,
    app_tx: mpsc::Sender<AppEvent>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        while let Ok(samples) = rx.recv() {
            match stt.transcribe(&samples) {
                Ok(Some(text)) => {
                    let _ = app_tx.send(AppEvent::Transcribed(text));
                }
                Ok(None) => {
                    let _ = app_tx.send(AppEvent::SttEmpty);
                }
                Err(e) => {
                    let _ = app_tx.send(AppEvent::SttError(e.to_string()));
                }
            }
        }
    })
}

#[allow(clippy::too_many_arguments)]
fn spawn_tts_worker(
    mut tts_en: Option<KokoroTts>,
    kokoro_paths: sherpa::KokoroPaths,
    tts_threads: i32,
    rx: mpsc::Receiver<TtsCommand>,
    cancel: Arc<AtomicBool>,
    mic_ctrl: Arc<MicControl>,
    app_tx: mpsc::Sender<AppEvent>,
    speaker_en: i32,
    speaker_pt: i32,
    speed: f32,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut tts_pt: Option<KokoroTts> = None;
        let mut next_cmd: Option<TtsCommand> = None;
        loop {
            let cmd = match next_cmd.take() {
                Some(c) => c,
                None => match rx.recv() {
                    Ok(c) => c,
                    Err(_) => break,
                },
            };

            match cmd {
                TtsCommand::Shutdown => break,
                TtsCommand::Speak(text) => {
                    if tts_en.is_none() {
                        continue;
                    }
                    if cancel.load(Ordering::Relaxed) {
                        while let Ok(queued) = rx.try_recv() {
                            if matches!(queued, TtsCommand::Shutdown) {
                                return;
                            }
                        }
                        cancel.store(false, Ordering::Relaxed);
                        continue;
                    }

                    mic_ctrl.is_speaking.store(true, Ordering::Relaxed);
                    let _ = app_tx.send(AppEvent::TtsStarted);

                    let is_pt = looks_portuguese(&text);
                    let (engine, sid) = if is_pt {
                        if tts_pt.is_none() {
                            match KokoroTts::new(&kokoro_paths, tts_threads, "pt-br") {
                                Ok(pt_engine) => tts_pt = Some(pt_engine),
                                Err(e) => {
                                    let _ = app_tx.send(AppEvent::TtsError(format!(
                                        "PT-BR TTS init failed: {e}"
                                    )));
                                }
                            }
                        }
                        if let Some(pt_engine) = tts_pt.as_mut() {
                            (pt_engine, speaker_pt)
                        } else {
                            (tts_en.as_mut().unwrap(), speaker_en)
                        }
                    } else {
                        (tts_en.as_mut().unwrap(), speaker_en)
                    };

                    match engine.generate(&text, sid, speed, &cancel) {
                        Ok(Some(samples)) if !samples.is_empty() => {
                            if let Err(e) =
                                play_pcm_interruptible(&samples, engine.sample_rate(), &cancel)
                            {
                                let _ = app_tx.send(AppEvent::TtsError(e.to_string()));
                            }
                        }
                        Ok(_) => {}
                        Err(e) => {
                            let _ = app_tx.send(AppEvent::TtsError(e.to_string()));
                        }
                    }

                    if cancel.load(Ordering::Relaxed) {
                        while let Ok(queued) = rx.try_recv() {
                            if matches!(queued, TtsCommand::Shutdown) {
                                mic_ctrl.is_speaking.store(false, Ordering::Relaxed);
                                return;
                            }
                        }
                        cancel.store(false, Ordering::Relaxed);
                        mic_ctrl.is_speaking.store(false, Ordering::Relaxed);
                        let _ = app_tx.send(AppEvent::TtsFinished);
                        continue;
                    }

                    match rx.try_recv() {
                        Ok(queued) => next_cmd = Some(queued),
                        Err(_) => {
                            mic_ctrl.is_speaking.store(false, Ordering::Relaxed);
                            let _ = app_tx.send(AppEvent::TtsFinished);
                        }
                    }
                }
            }
        }
    })
}

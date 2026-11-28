use crate::state::{Backend, BridgeState};
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Help,
    Status,
    Backend(Option<String>),
    Thinking(Option<String>),
    Trace(Option<String>),
    Resume(Option<String>),
    Remind(Option<String>),
    Pulse(Option<String>),
    Bg(Option<String>),
    Fav,
    New,
    Cd(Option<String>),
    Cancel,
    Unknown(String),
}

pub fn parse_command(text: &str) -> Option<Command> {
    let trimmed = text.trim();
    if !trimmed.starts_with('/') {
        return None;
    }

    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let raw_cmd = parts.next()?;
    let arg = parts
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    // Strip optional @BotName suffix from Telegram commands.
    let cmd = raw_cmd.split('@').next().unwrap_or(raw_cmd);

    Some(match cmd {
        "/help" | "/start" => Command::Help,
        "/status" => Command::Status,
        "/backend" => Command::Backend(arg),
        "/thinking" | "/effort" => Command::Thinking(arg),
        "/trace" => Command::Trace(arg),
        "/resume" | "/sessions" | "/switch" => Command::Resume(arg),
        "/remind" | "/reminder" => Command::Remind(arg),
        "/dots" | "/pulse" => Command::Pulse(arg),
        "/bg" | "/background" => Command::Bg(arg),
        "/fav" | "/favorite" | "/star" => Command::Fav,
        "/new" => Command::New,
        "/cd" => Command::Cd(arg),
        "/cancel" => Command::Cancel,
        other => Command::Unknown(other.to_string()),
    })
}

pub fn help_text() -> &'static str {
    "Commands:\n\
     /status - show backend, session, workdir, thinking, and state\n\
     /resume [query|#|id] - browse Agy/Pi/Favs tabs, search, or resume a session\n\
     /remind <30m|18:30|daily HH:MM|every ...|list|clear> [note] - set or manage reminders\n\
     /dots [on|off|status|now|every <dur>|toggle <watcher>] - manage Ciel Dots\n\
     /bg <task> - run a read-only background research task without blocking chat\n\
     /fav - star or unstar the current active session\n\
     /thinking [default|off|minimal|low|medium|high|xhigh|max] - set reasoning effort\n\
     /trace [on|off] - toggle collapsible thinking trace above replies\n\
     /backend [agy|pi] - show or switch AI backend\n\
     /new - start a fresh conversation/session for the active backend\n\
     /cd <path> - change working directory\n\
     /cancel - abort the currently running prompt and clear queue\n\
     /help - show this message"
}

pub fn format_status(state: &BridgeState, busy: bool, uptime: Duration) -> String {
    let session = state.active_session().unwrap_or("(new)");
    let thinking = state
        .thinking_level
        .as_deref()
        .unwrap_or("default (medium)");
    let trace = if state.show_thinking { "on" } else { "off" };
    let secs = uptime.as_secs();
    let hours = secs / 3600;
    let mins = (secs % 3600) / 60;
    format!(
        "Backend: {}\nSession: {}\nThinking: {} (trace: {})\nWorkdir: {}\nState: {}\nUptime: {}h {}m",
        state.backend,
        session,
        thinking,
        trace,
        state.workdir.display(),
        if busy { "running" } else { "idle" },
        hours,
        mins
    )
}

pub fn handle_thinking(state: &mut BridgeState, arg: Option<&str>) -> (String, bool) {
    let Some(raw) = arg else {
        let cur = state
            .thinking_level
            .as_deref()
            .unwrap_or("default (medium)");
        let trace = if state.show_thinking { "on" } else { "off" };
        return (
            format!(
                "Thinking effort: {cur} (trace: {trace})\nUse /thinking default|off|minimal|low|medium|high|xhigh|max or /trace on|off"
            ),
            false,
        );
    };

    let lower = raw.trim().to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("trace") {
        let sub = rest.trim();
        return handle_trace(state, (!sub.is_empty()).then_some(sub));
    }

    match lower.as_str() {
        "default" | "reset" => {
            state.thinking_level = None;
            (
                "Thinking effort reset to harness default (medium).".into(),
                true,
            )
        }
        "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max" => {
            state.thinking_level = Some(lower.clone());
            let note = if matches!(lower.as_str(), "off" | "minimal") {
                " (note: agy floors this to low)"
            } else {
                ""
            };
            (format!("Thinking effort set to {lower}{note}."), true)
        }
        _ => (
            format!(
                "Unknown thinking level '{raw}'. Valid: default, off, minimal, low, medium, high, xhigh, max."
            ),
            false,
        ),
    }
}

pub fn handle_trace(state: &mut BridgeState, arg: Option<&str>) -> (String, bool) {
    match arg.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        None => {
            state.show_thinking = !state.show_thinking;
            let status = if state.show_thinking { "on" } else { "off" };
            (
                format!("Collapsible thinking trace toggled {status}."),
                true,
            )
        }
        Some("on" | "true" | "1" | "yes") => {
            state.show_thinking = true;
            ("Collapsible thinking trace enabled.".into(), true)
        }
        Some("off" | "false" | "0" | "no") => {
            state.show_thinking = false;
            ("Collapsible thinking trace disabled.".into(), true)
        }
        Some(other) => (
            format!("Unknown trace setting '{other}'. Use /trace on or /trace off."),
            false,
        ),
    }
}

pub fn handle_backend(state: &mut BridgeState, arg: Option<&str>) -> (String, bool) {
    match arg {
        None => (
            format!(
                "Active backend: {} (use /backend agy or /backend pi)",
                state.backend
            ),
            false,
        ),
        Some(name) => match Backend::parse(name) {
            Some(b) => {
                state.backend = b;
                (format!("Switched backend to {b}."), true)
            }
            None => (
                format!("Unknown backend '{name}'. Valid options: agy, pi."),
                false,
            ),
        },
    }
}

pub fn handle_cd(state: &mut BridgeState, arg: Option<&str>) -> (String, bool) {
    let Some(raw) = arg else {
        return (
            format!("Current workdir: {}", state.workdir.display()),
            false,
        );
    };

    let candidate = expand_path(raw, &state.workdir);
    match std::fs::canonicalize(&candidate) {
        Ok(canonical) if canonical.is_dir() => {
            state.workdir = canonical;
            (format!("Workdir set to {}", state.workdir.display()), true)
        }
        _ => (
            format!("Directory not found: {}", candidate.display()),
            false,
        ),
    }
}

fn expand_path(raw: &str, base: &std::path::Path) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    if raw == "~"
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home);
    }
    let p = PathBuf::from(raw);
    if p.is_absolute() { p } else { base.join(p) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_commands_handles_bot_suffix_and_args() {
        assert_eq!(parse_command("/status@MyBot"), Some(Command::Status));
        assert_eq!(
            parse_command("/backend pi"),
            Some(Command::Backend(Some("pi".into())))
        );
        assert_eq!(
            parse_command("/cd ~/Projects"),
            Some(Command::Cd(Some("~/Projects".into())))
        );
        assert_eq!(parse_command("/resume"), Some(Command::Resume(None)));
        assert_eq!(
            parse_command("/switch 2"),
            Some(Command::Resume(Some("2".into())))
        );
        assert_eq!(
            parse_command("/sessions abc123"),
            Some(Command::Resume(Some("abc123".into())))
        );
        assert_eq!(parse_command("plain message"), None);
    }

    #[test]
    fn handle_backend_switches_valid_and_rejects_invalid() {
        let mut state = BridgeState::default();
        let (msg, changed) = handle_backend(&mut state, Some("pi"));
        assert!(changed);
        assert_eq!(state.backend, Backend::Pi);
        assert!(msg.contains("pi"));

        let (_, changed) = handle_backend(&mut state, Some("bogus"));
        assert!(!changed);
        assert_eq!(state.backend, Backend::Pi);
    }

    #[test]
    fn handle_thinking_and_trace_update_state() {
        let mut state = BridgeState::default();
        assert_eq!(state.thinking_level, None);
        assert!(state.show_thinking);

        let (_, changed) = handle_thinking(&mut state, Some("high"));
        assert!(changed);
        assert_eq!(state.thinking_level.as_deref(), Some("high"));

        let (_, changed) = handle_thinking(&mut state, Some("default"));
        assert!(changed);
        assert_eq!(state.thinking_level, None);

        let (_, changed) = handle_trace(&mut state, Some("off"));
        assert!(changed);
        assert!(!state.show_thinking);

        let (_, changed) = handle_thinking(&mut state, Some("trace on"));
        assert!(changed);
        assert!(state.show_thinking);
    }
}

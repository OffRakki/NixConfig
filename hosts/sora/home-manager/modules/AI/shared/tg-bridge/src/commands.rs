use crate::state::{Backend, BridgeState};
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Help,
    Status,
    Backend(Option<String>),
    Resume(Option<String>),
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
        "/resume" | "/sessions" | "/switch" => Command::Resume(arg),
        "/fav" | "/favorite" | "/star" => Command::Fav,
        "/new" => Command::New,
        "/cd" => Command::Cd(arg),
        "/cancel" => Command::Cancel,
        other => Command::Unknown(other.to_string()),
    })
}

pub fn help_text() -> &'static str {
    "Commands:\n\
     /status - show backend, session, workdir, and state\n\
     /resume [query|#|id] - browse Agy/Pi/Favs tabs, search, or resume a session\n\
     /fav - star or unstar the current active session\n\
     /backend [agy|pi] - show or switch AI backend\n\
     /new - start a fresh conversation/session for the active backend\n\
     /cd <path> - change working directory\n\
     /cancel - abort the currently running prompt\n\
     /help - show this message"
}

pub fn format_status(state: &BridgeState, busy: bool, uptime: Duration) -> String {
    let session = state.active_session().unwrap_or("(new)");
    let secs = uptime.as_secs();
    let hours = secs / 3600;
    let mins = (secs % 3600) / 60;
    format!(
        "Backend: {}\nSession: {}\nWorkdir: {}\nState: {}\nUptime: {}h {}m",
        state.backend,
        session,
        state.workdir.display(),
        if busy { "running" } else { "idle" },
        hours,
        mins
    )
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
}

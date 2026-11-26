use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_RECENT_PINGS: usize = 20;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Reminder {
    pub id: String,
    pub due_unix: u64,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PulseState {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_interval_mins")]
    pub interval_mins: u64,
    #[serde(default)]
    pub reminders: Vec<Reminder>,
    #[serde(default)]
    pub last_failed_units: BTreeSet<String>,
    #[serde(default)]
    pub last_disk_alerts: BTreeSet<String>,
    #[serde(default)]
    pub last_calendar_alerts: BTreeSet<String>,
    #[serde(default)]
    pub last_brief_date: Option<String>,
    #[serde(default)]
    pub last_ambient_ts: u64,
    #[serde(default)]
    pub recent_pings: HashMap<String, String>,
    #[serde(default)]
    pub ping_order: Vec<String>,
}

fn default_true() -> bool {
    true
}

fn default_interval_mins() -> u64 {
    30
}

impl Default for PulseState {
    fn default() -> Self {
        Self {
            enabled: true,
            interval_mins: 30,
            reminders: Vec::new(),
            last_failed_units: BTreeSet::new(),
            last_disk_alerts: BTreeSet::new(),
            last_calendar_alerts: BTreeSet::new(),
            last_brief_date: None,
            last_ambient_ts: 0,
            recent_pings: HashMap::new(),
            ping_order: Vec::new(),
        }
    }
}

impl PulseState {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)
            .with_context(|| format!("failed to read pulse state {}", path.display()))?;
        let st: Self = serde_json::from_str(&raw)
            .with_context(|| format!("failed to parse pulse state {}", path.display()))?;
        Ok(st)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_string_pretty(self)?)?;
        fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn record_ping(&mut self, text: &str) -> String {
        let id = uuid::Uuid::new_v4().to_string()[..8].to_string();
        self.recent_pings.insert(id.clone(), text.to_string());
        self.ping_order.push(id.clone());
        while self.ping_order.len() > MAX_RECENT_PINGS {
            let old = self.ping_order.remove(0);
            self.recent_pings.remove(&old);
        }
        id
    }

    pub fn pop_due_reminders(&mut self, now_unix: u64) -> Vec<Reminder> {
        let mut due = Vec::new();
        let mut keep = Vec::new();
        for r in self.reminders.drain(..) {
            if r.due_unix <= now_unix {
                due.push(r);
            } else {
                keep.push(r);
            }
        }
        self.reminders = keep;
        due
    }
}

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Parses `/remind` arguments such as:
/// - `30m check the print`
/// - `in 1h30m stretch`
/// - `at 18:30 review PR`
/// - `18:30 review PR`
pub fn parse_reminder_args(raw: &str, now: u64) -> Result<(u64, String)> {
    let trimmed = raw.trim();
    let trimmed = trimmed
        .strip_prefix("in ")
        .or_else(|| trimmed.strip_prefix("at "))
        .unwrap_or(trimmed)
        .trim();

    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let when_str = parts
        .next()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("usage: /remind <30m|2h|18:30> <note>"))?;
    let note = parts
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("missing reminder note — usage: /remind <30m|2h|18:30> <note>"))?;

    if let Some(secs) = parse_relative_duration(when_str) {
        return Ok((now + secs, note.to_string()));
    }
    if let Some(due) = parse_clock_time(when_str, now) {
        return Ok((due, note.to_string()));
    }

    Err(anyhow!(
        "couldn't parse time '{when_str}'. Examples: 15m, 2h, 1h30m, 18:30"
    ))
}

fn parse_relative_duration(spec: &str) -> Option<u64> {
    let s = spec.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    let mut total: u64 = 0;
    let mut num = String::new();
    let mut found_unit = false;

    for ch in s.chars() {
        if ch.is_ascii_digit() {
            num.push(ch);
        } else {
            let val: u64 = num.parse().ok()?;
            num.clear();
            let mult = match ch {
                's' => 1,
                'm' => 60,
                'h' => 3600,
                'd' => 86_400,
                _ => return None,
            };
            total = total.checked_add(val.checked_mul(mult)?)?;
            found_unit = true;
        }
    }

    if found_unit && num.is_empty() && total > 0 {
        Some(total)
    } else {
        None
    }
}

fn parse_clock_time(spec: &str, now: u64) -> Option<u64> {
    let (h_str, m_str) = spec.split_once(':')?;
    let target_h: u32 = h_str.parse().ok()?;
    let target_m: u32 = m_str.parse().ok()?;
    if target_h > 23 || target_m > 59 {
        return None;
    }
    let (cur_h, cur_m, cur_s) = local_hms()?;
    let cur_secs = u64::from(cur_h) * 3600 + u64::from(cur_m) * 60 + u64::from(cur_s);
    let target_secs = u64::from(target_h) * 3600 + u64::from(target_m) * 60;
    let delta = if target_secs > cur_secs {
        target_secs - cur_secs
    } else {
        86_400 - (cur_secs - target_secs)
    };
    Some(now + delta)
}

fn local_hms() -> Option<(u32, u32, u32)> {
    let out = Command::new("date").arg("+%H:%M:%S").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let parts: Vec<&str> = text.trim().split(':').collect();
    if parts.len() != 3 {
        return None;
    }
    Some((
        parts[0].parse().ok()?,
        parts[1].parse().ok()?,
        parts[2].parse().ok()?,
    ))
}

pub fn local_date_and_hour() -> Option<(String, u32)> {
    let out = Command::new("date").arg("+%Y-%m-%d %H").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut parts = text.split_whitespace();
    let date = parts.next()?.to_string();
    let hour: u32 = parts.next()?.parse().ok()?;
    Some((date, hour))
}

pub fn format_relative_eta(due_unix: u64, now: u64) -> String {
    let diff = due_unix.saturating_sub(now);
    if diff < 60 {
        format!("{diff}s")
    } else if diff < 3600 {
        format!("{}m", diff / 60)
    } else if diff < 86_400 {
        let h = diff / 3600;
        let m = (diff % 3600) / 60;
        if m == 0 {
            format!("{h}h")
        } else {
            format!("{h}h {m}m")
        }
    } else {
        let d = diff / 86_400;
        let h = (diff % 86_400) / 3600;
        format!("{d}d {h}h")
    }
}

#[derive(Debug, Default)]
pub struct PulseSignals {
    pub newly_failed_units: Vec<String>,
    pub high_disk_mounts: Vec<String>,
    pub upcoming_events: Vec<String>,
    pub daily_brief_snapshot: Option<String>,
    pub ambient_check: bool,
}

impl PulseSignals {
    pub fn has_anything(&self) -> bool {
        !self.newly_failed_units.is_empty()
            || !self.high_disk_mounts.is_empty()
            || !self.upcoming_events.is_empty()
            || self.daily_brief_snapshot.is_some()
            || self.ambient_check
    }

    pub fn build_prompt(&self, forced: bool) -> String {
        let mut sections = Vec::new();
        if !self.newly_failed_units.is_empty() {
            sections.push(format!(
                "Newly failed systemd units on sora:\n- {}",
                self.newly_failed_units.join("\n- ")
            ));
        }
        if !self.high_disk_mounts.is_empty() {
            sections.push(format!(
                "High disk usage alerts (>=85%):\n- {}",
                self.high_disk_mounts.join("\n- ")
            ));
        }
        if !self.upcoming_events.is_empty() {
            sections.push(format!(
                "Upcoming calendar events (next 45m):\n- {}",
                self.upcoming_events.join("\n- ")
            ));
        }
        if let Some(brief) = &self.daily_brief_snapshot {
            sections.push(format!("Daily brief snapshot:\n{brief}"));
        }
        if self.ambient_check && sections.is_empty() {
            sections.push(
                "Ambient periodic check-in: check if there's anything genuinely useful in Lucky's today calendar, todos, or recent Obsidian Ciel brain notes worth a brief friendly ping."
                    .into(),
            );
        }

        let noop_rule = if forced {
            "Lucky manually triggered /pulse now, so always reply with a crisp status summary (do not output NOOP)."
        } else {
            "If nothing here is genuinely worth interrupting Lucky for right now, reply with the exact single word NOOP and nothing else."
        };

        format!(
            "You are running a READ-ONLY proactive background pulse for Lucky on Telegram.\n\
             Rules:\n\
             - Do NOT edit files, run mutating commands, or trigger sudo/pushes.\n\
             - Keep your message concise, natural, and in Ciel's third-person voice.\n\
             - {noop_rule}\n\n\
             Signals:\n{}",
            sections.join("\n\n")
        )
    }
}

/// Stage 1 deterministic collector (0 LLM tokens). Updates `pulse` dedup sets in-place.
pub fn collect_signals(
    pulse: &mut PulseState,
    now: u64,
    last_user_activity_unix: u64,
    forced: bool,
) -> PulseSignals {
    let mut sig = PulseSignals::default();

    // 1. Failed systemd units (system + user)
    let current_failed = collect_failed_units();
    for unit in &current_failed {
        if !pulse.last_failed_units.contains(unit) {
            sig.newly_failed_units.push(unit.clone());
        }
    }
    pulse.last_failed_units = current_failed;

    // 2. Disk usage >= 85%
    let current_disk = collect_high_disk();
    for entry in &current_disk {
        if !pulse.last_disk_alerts.contains(entry) {
            sig.high_disk_mounts.push(entry.clone());
        }
    }
    pulse.last_disk_alerts = current_disk;

    // 3. Upcoming calendar events (next 45m)
    let upcoming = collect_upcoming_calendar();
    for ev in &upcoming {
        if !pulse.last_calendar_alerts.contains(ev) {
            sig.upcoming_events.push(ev.clone());
        }
    }
    pulse.last_calendar_alerts = upcoming;

    // 4. Daily brief (once per day after 09:00 local time, or when forced via /pulse now)
    let want_brief = if forced {
        true
    } else if let Some((today, hour)) = local_date_and_hour() {
        hour >= 9 && pulse.last_brief_date.as_deref() != Some(today.as_str())
    } else {
        false
    };
    if want_brief {
        if let Some((today, _)) = local_date_and_hour() {
            pulse.last_brief_date = Some(today);
        }
        sig.daily_brief_snapshot = Some(collect_today_snapshot());
    }

    // 5. Ambient check-in (at most once every 6 hours, and only if Lucky has been quiet >= 1h)
    let since_ambient = now.saturating_sub(pulse.last_ambient_ts);
    let since_user = now.saturating_sub(last_user_activity_unix);
    if !forced && !sig.has_anything() && since_ambient >= 6 * 3600 && since_user >= 3600 {
        pulse.last_ambient_ts = now;
        sig.ambient_check = true;
    }

    sig
}

fn collect_failed_units() -> BTreeSet<String> {
    let mut failed = BTreeSet::new();
    for (prefix, args) in [
        ("system:", vec!["--failed", "--no-legend", "--plain"]),
        (
            "user:",
            vec!["--user", "--failed", "--no-legend", "--plain"],
        ),
    ] {
        if let Ok(out) = Command::new("systemctl").args(&args).output()
            && out.status.success()
        {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                if let Some(unit) = line.split_whitespace().next()
                    && !unit.is_empty()
                {
                    failed.insert(format!("{prefix}{unit}"));
                }
            }
        }
    }
    failed
}

fn collect_high_disk() -> BTreeSet<String> {
    let mut alerts = BTreeSet::new();
    let Ok(out) = Command::new("df")
        .args(["-P", "-h", "/", "/persist", "/home"])
        .output()
    else {
        return alerts;
    };
    if !out.status.success() {
        return alerts;
    }
    for line in String::from_utf8_lossy(&out.stdout).lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 6 {
            let pct_str = cols[4].trim_end_matches('%');
            if let Ok(pct) = pct_str.parse::<u32>()
                && pct >= 85
            {
                alerts.insert(format!("{} at {}% ({} free)", cols[5], pct, cols[3]));
            }
        }
    }
    alerts
}

fn collect_upcoming_calendar() -> BTreeSet<String> {
    let mut events = BTreeSet::new();
    let Ok(out) = Command::new("khal")
        .args(["list", "now", "45m", "--format", "{start-time} {title}"])
        .output()
    else {
        return events;
    };
    if !out.status.success() {
        return events;
    }
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let trimmed = line.trim();
        if !trimmed.is_empty()
            && !trimmed.starts_with("Today")
            && !trimmed.starts_with("Tomorrow")
            && !trimmed.contains("No events")
        {
            events.insert(trimmed.to_string());
        }
    }
    events
}

fn collect_today_snapshot() -> String {
    let mut parts = Vec::new();

    if let Ok(out) = Command::new("khal").args(["list", "today", "24h"]).output()
        && out.status.success()
    {
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !text.is_empty() {
            parts.push(format!("Calendar (next 24h):\n{text}"));
        }
    }

    if let Ok(out) = Command::new("todo").arg("list").output()
        && out.status.success()
    {
        let raw_todos = String::from_utf8_lossy(&out.stdout);
        let lines: Vec<&str> = raw_todos
            .lines()
            .take(15)
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        if !lines.is_empty() {
            parts.push(format!("Todos:\n{}", lines.join("\n")));
        }
    }

    let failed = collect_failed_units();
    if failed.is_empty() {
        parts.push("Systemd: 0 failed units".into());
    } else {
        let list: Vec<&str> = failed.iter().map(String::as_str).collect();
        parts.push(format!("Systemd failed units: {}", list.join(", ")));
    }

    if let Ok(out) = Command::new("df").args(["-h", "/", "/persist"]).output()
        && out.status.success()
    {
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !text.is_empty() {
            parts.push(format!("Disk:\n{text}"));
        }
    }

    parts.join("\n\n")
}

pub fn default_pulse_path(state_path: &Path) -> PathBuf {
    state_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("pulse.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_reminder_args_supports_relative_durations() {
        let now = 1_700_000_000;
        let (due, note) = parse_reminder_args("30m check print", now).unwrap();
        assert_eq!(due, now + 1800);
        assert_eq!(note, "check print");

        let (due2, note2) = parse_reminder_args("in 1h30m stretch", now).unwrap();
        assert_eq!(due2, now + 5400);
        assert_eq!(note2, "stretch");

        assert!(parse_reminder_args("bogus hi", now).is_err());
        assert!(parse_reminder_args("30m", now).is_err());
    }

    #[test]
    fn pulse_state_records_pings_and_pops_due_reminders() {
        let mut st = PulseState::default();
        st.reminders.push(Reminder {
            id: "r1".into(),
            due_unix: 100,
            note: "due".into(),
        });
        st.reminders.push(Reminder {
            id: "r2".into(),
            due_unix: 200,
            note: "later".into(),
        });

        let due = st.pop_due_reminders(150);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].note, "due");
        assert_eq!(st.reminders.len(), 1);

        let id = st.record_ping("hello ping");
        assert_eq!(
            st.recent_pings.get(&id).map(String::as_str),
            Some("hello ping")
        );
    }
}

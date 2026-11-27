use crate::sessions::list_recent_sessions;
use crate::state::Backend;
use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_RECENT_PINGS: usize = 30;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum RepeatSchedule {
    Interval {
        secs: u64,
    },
    Daily {
        hour: u32,
        minute: u32,
    },
    Weekly {
        weekday: u32,
        hour: u32,
        minute: u32,
    }, // 0 = Sun .. 6 = Sat
}

impl RepeatSchedule {
    pub fn label(&self) -> String {
        match self {
            Self::Interval { secs } => format!("every {}", format_duration_short(*secs)),
            Self::Daily { hour, minute } => format!("daily {hour:02}:{minute:02}"),
            Self::Weekly {
                weekday,
                hour,
                minute,
            } => format!("every {} {hour:02}:{minute:02}", weekday_name(*weekday)),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Reminder {
    pub id: String,
    pub due_unix: u64,
    pub note: String,
    #[serde(default)]
    pub repeat: Option<RepeatSchedule>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PulseWatches {
    #[serde(default = "default_true")]
    pub systemd: bool,
    #[serde(default = "default_true")]
    pub disk: bool,
    #[serde(default = "default_true")]
    pub containers: bool,
    #[serde(default = "default_true")]
    pub syncthing: bool,
    #[serde(default = "default_true")]
    pub calendar: bool,
    #[serde(default = "default_true")]
    pub brief: bool,
    #[serde(default = "default_true")]
    pub finance: bool,
    #[serde(default = "default_true")]
    pub ambient: bool,
}

impl Default for PulseWatches {
    fn default() -> Self {
        Self {
            systemd: true,
            disk: true,
            containers: true,
            syncthing: true,
            calendar: true,
            brief: true,
            finance: true,
            ambient: true,
        }
    }
}

impl PulseWatches {
    pub fn toggle(&mut self, name: &str) -> Result<(&'static str, bool)> {
        match name.trim().to_ascii_lowercase().as_str() {
            "systemd" | "units" => {
                self.systemd = !self.systemd;
                Ok(("systemd", self.systemd))
            }
            "disk" | "storage" => {
                self.disk = !self.disk;
                Ok(("disk", self.disk))
            }
            "containers" | "podman" => {
                self.containers = !self.containers;
                Ok(("containers", self.containers))
            }
            "syncthing" | "sync" => {
                self.syncthing = !self.syncthing;
                Ok(("syncthing", self.syncthing))
            }
            "calendar" | "cal" => {
                self.calendar = !self.calendar;
                Ok(("calendar", self.calendar))
            }
            "brief" | "daily" => {
                self.brief = !self.brief;
                Ok(("brief", self.brief))
            }
            "finance" | "budget" => {
                self.finance = !self.finance;
                Ok(("finance", self.finance))
            }
            "ambient" | "memory" => {
                self.ambient = !self.ambient;
                Ok(("ambient", self.ambient))
            }
            other => Err(anyhow!(
                "Unknown watcher '{other}'. Valid: systemd, disk, containers, syncthing, calendar, brief, finance, ambient."
            )),
        }
    }

    pub fn summary(&self) -> String {
        let on_off = |b: bool| if b { "on" } else { "off" };
        format!(
            "systemd={}, disk={}, containers={}, syncthing={}, calendar={}, brief={}, finance={}, ambient={}",
            on_off(self.systemd),
            on_off(self.disk),
            on_off(self.containers),
            on_off(self.syncthing),
            on_off(self.calendar),
            on_off(self.brief),
            on_off(self.finance),
            on_off(self.ambient)
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PulseState {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_interval_mins")]
    pub interval_mins: u64,
    #[serde(default)]
    pub watches: PulseWatches,
    #[serde(default)]
    pub reminders: Vec<Reminder>,
    #[serde(default)]
    pub last_failed_units: BTreeSet<String>,
    #[serde(default)]
    pub last_disk_alerts: BTreeSet<String>,
    #[serde(default)]
    pub last_container_alerts: BTreeSet<String>,
    #[serde(default)]
    pub last_syncthing_conflicts: BTreeSet<String>,
    #[serde(default)]
    pub last_calendar_alerts: BTreeSet<String>,
    #[serde(default)]
    pub last_brief_date: Option<String>,
    #[serde(default)]
    pub last_finance_week: Option<String>,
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
            watches: PulseWatches::default(),
            reminders: Vec::new(),
            last_failed_units: BTreeSet::new(),
            last_disk_alerts: BTreeSet::new(),
            last_container_alerts: BTreeSet::new(),
            last_syncthing_conflicts: BTreeSet::new(),
            last_calendar_alerts: BTreeSet::new(),
            last_brief_date: None,
            last_finance_week: None,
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
                if let Some(rep) = &r.repeat {
                    let next_due = next_occurrence(rep, now_unix);
                    keep.push(Reminder {
                        id: r.id.clone(),
                        due_unix: next_due,
                        note: r.note.clone(),
                        repeat: Some(rep.clone()),
                    });
                }
                due.push(r);
            } else {
                keep.push(r);
            }
        }
        keep.sort_by_key(|r| r.due_unix);
        self.reminders = keep;
        due
    }
}

fn next_occurrence(rep: &RepeatSchedule, now: u64) -> u64 {
    match rep {
        RepeatSchedule::Interval { secs } => now + (*secs).max(60),
        RepeatSchedule::Daily { hour, minute } => {
            next_clock_unix(*hour, *minute, now).unwrap_or(now + 86_400)
        }
        RepeatSchedule::Weekly {
            weekday,
            hour,
            minute,
        } => next_weekday_unix(*weekday, *hour, *minute, now).unwrap_or(now + 7 * 86_400),
    }
}

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Parses `/remind` arguments:
/// - `30m check the print` / `in 1h30m stretch`
/// - `18:30 review PR` / `at 18:30 review PR`
/// - `daily 20:00 stretch` / `every day 20:00 stretch`
/// - `every mon 09:00 weekly review`
/// - `every 2h drink water`
pub fn parse_reminder_args(raw: &str, now: u64) -> Result<(u64, String, Option<RepeatSchedule>)> {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();

    // `daily HH:MM <note>`
    if let Some(rest) = strip_prefix_ci(trimmed, "daily ") {
        let mut parts = rest.trim().splitn(2, char::is_whitespace);
        let time_str = parts.next().unwrap_or("");
        let note = parts
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow!("usage: /remind daily HH:MM <note>"))?;
        let (h, m) = parse_hm(time_str)
            .ok_or_else(|| anyhow!("invalid time '{time_str}' (expected HH:MM)"))?;
        let due =
            next_clock_unix(h, m, now).ok_or_else(|| anyhow!("could not compute local time"))?;
        return Ok((
            due,
            note.to_string(),
            Some(RepeatSchedule::Daily { hour: h, minute: m }),
        ));
    }

    // `every ...`
    if lower.starts_with("every ") {
        let rest = trimmed[6..].trim();
        // `every day HH:MM <note>`
        if let Some(day_rest) = strip_prefix_ci(rest, "day ") {
            let mut parts = day_rest.trim().splitn(2, char::is_whitespace);
            let time_str = parts.next().unwrap_or("");
            let note = parts
                .next()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("usage: /remind every day HH:MM <note>"))?;
            let (h, m) = parse_hm(time_str)
                .ok_or_else(|| anyhow!("invalid time '{time_str}' (expected HH:MM)"))?;
            let due = next_clock_unix(h, m, now)
                .ok_or_else(|| anyhow!("could not compute local time"))?;
            return Ok((
                due,
                note.to_string(),
                Some(RepeatSchedule::Daily { hour: h, minute: m }),
            ));
        }

        let mut parts = rest.splitn(2, char::is_whitespace);
        let first = parts.next().unwrap_or("");
        let after_first = parts.next().map(str::trim).unwrap_or("");

        // `every <weekday> HH:MM <note>`
        if let Some(wd) = parse_weekday(first) {
            let mut p2 = after_first.splitn(2, char::is_whitespace);
            let time_str = p2.next().unwrap_or("");
            let note = p2
                .next()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("usage: /remind every mon 09:00 <note>"))?;
            let (h, m) = parse_hm(time_str)
                .ok_or_else(|| anyhow!("invalid time '{time_str}' (expected HH:MM)"))?;
            let due = next_weekday_unix(wd, h, m, now)
                .ok_or_else(|| anyhow!("could not compute local weekday"))?;
            return Ok((
                due,
                note.to_string(),
                Some(RepeatSchedule::Weekly {
                    weekday: wd,
                    hour: h,
                    minute: m,
                }),
            ));
        }

        // `every <duration> <note>`
        if let Some(secs) = parse_relative_duration(first) {
            if after_first.is_empty() {
                return Err(anyhow!("usage: /remind every 2h <note>"));
            }
            let secs = secs.max(60);
            return Ok((
                now + secs,
                after_first.to_string(),
                Some(RepeatSchedule::Interval { secs }),
            ));
        }

        return Err(anyhow!(
            "couldn't parse recurring schedule '{rest}'. Examples: every 2h ..., every day 09:00 ..., every mon 09:00 ..."
        ));
    }

    // One-shot: `[in|at] <30m|2h|18:30> <note>`
    let stripped = strip_prefix_ci(trimmed, "in ")
        .or_else(|| strip_prefix_ci(trimmed, "at "))
        .unwrap_or(trimmed)
        .trim();

    let mut parts = stripped.splitn(2, char::is_whitespace);
    let when_str = parts
        .next()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("usage: /remind <30m|2h|18:30|every ...> <note>"))?;
    let note = parts
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("missing reminder note — usage: /remind <30m|2h|18:30> <note>"))?;

    if let Some(secs) = parse_relative_duration(when_str) {
        return Ok((now + secs, note.to_string(), None));
    }
    if let Some((h, m)) = parse_hm(when_str)
        && let Some(due) = next_clock_unix(h, m, now)
    {
        return Ok((due, note.to_string(), None));
    }

    Err(anyhow!(
        "couldn't parse time '{when_str}'. Examples: 15m, 2h, 1h30m, 18:30, daily 09:00, every mon 09:00"
    ))
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

pub fn parse_relative_duration(spec: &str) -> Option<u64> {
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

fn parse_hm(spec: &str) -> Option<(u32, u32)> {
    let (h_str, m_str) = spec.split_once(':')?;
    let h: u32 = h_str.parse().ok()?;
    let m: u32 = m_str.parse().ok()?;
    if h <= 23 && m <= 59 {
        Some((h, m))
    } else {
        None
    }
}

fn parse_weekday(s: &str) -> Option<u32> {
    match s.trim().to_ascii_lowercase().as_str() {
        "sun" | "sunday" | "dom" => Some(0),
        "mon" | "monday" | "seg" => Some(1),
        "tue" | "tuesday" | "ter" => Some(2),
        "wed" | "wednesday" | "qua" => Some(3),
        "thu" | "thursday" | "qui" => Some(4),
        "fri" | "friday" | "sex" => Some(5),
        "sat" | "saturday" | "sab" => Some(6),
        _ => None,
    }
}

fn weekday_name(wd: u32) -> &'static str {
    match wd {
        0 => "Sun",
        1 => "Mon",
        2 => "Tue",
        3 => "Wed",
        4 => "Thu",
        5 => "Fri",
        _ => "Sat",
    }
}

fn next_clock_unix(target_h: u32, target_m: u32, now: u64) -> Option<u64> {
    let (_, cur_h, cur_m, cur_s) = local_wday_hms()?;
    let cur_secs = u64::from(cur_h) * 3600 + u64::from(cur_m) * 60 + u64::from(cur_s);
    let target_secs = u64::from(target_h) * 3600 + u64::from(target_m) * 60;
    let delta = if target_secs > cur_secs {
        target_secs - cur_secs
    } else {
        86_400 - (cur_secs - target_secs)
    };
    Some(now + delta)
}

fn next_weekday_unix(target_wd: u32, target_h: u32, target_m: u32, now: u64) -> Option<u64> {
    let (cur_wd, cur_h, cur_m, cur_s) = local_wday_hms()?;
    let cur_secs = u64::from(cur_h) * 3600 + u64::from(cur_m) * 60 + u64::from(cur_s);
    let target_secs = u64::from(target_h) * 3600 + u64::from(target_m) * 60;
    let mut days_ahead = (target_wd + 7 - cur_wd) % 7;
    if days_ahead == 0 && target_secs <= cur_secs {
        days_ahead = 7;
    }
    let delta = u64::from(days_ahead) * 86_400 + target_secs - cur_secs;
    Some(now + delta)
}

fn local_wday_hms() -> Option<(u32, u32, u32, u32)> {
    let out = Command::new("date").arg("+%w:%H:%M:%S").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let parts: Vec<&str> = text.trim().split(':').collect();
    if parts.len() != 4 {
        return None;
    }
    Some((
        parts[0].parse().ok()?,
        parts[1].parse().ok()?,
        parts[2].parse().ok()?,
        parts[3].parse().ok()?,
    ))
}

pub fn local_date_info() -> Option<(String, u32, u32, String)> {
    // Returns (YYYY-MM-DD, hour, day_of_month, YYYY-Www)
    let out = Command::new("date")
        .arg("+%Y-%m-%d %H %d %G-W%V")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let parts: Vec<&str> = text.split_whitespace().collect();
    if parts.len() != 4 {
        return None;
    }
    Some((
        parts[0].to_string(),
        parts[1].parse().ok()?,
        parts[2].parse().ok()?,
        parts[3].to_string(),
    ))
}

pub fn format_relative_eta(due_unix: u64, now: u64) -> String {
    format_duration_short(due_unix.saturating_sub(now))
}

pub fn format_duration_short(diff: u64) -> String {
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
    pub unhealthy_containers: Vec<String>,
    pub syncthing_conflicts: Vec<String>,
    pub upcoming_events: Vec<String>,
    pub daily_brief_snapshot: Option<String>,
    pub finance_nudge: bool,
    pub ambient_context: Option<String>,
}

impl PulseSignals {
    pub fn has_anything(&self) -> bool {
        !self.newly_failed_units.is_empty()
            || !self.high_disk_mounts.is_empty()
            || !self.unhealthy_containers.is_empty()
            || !self.syncthing_conflicts.is_empty()
            || !self.upcoming_events.is_empty()
            || self.daily_brief_snapshot.is_some()
            || self.finance_nudge
            || self.ambient_context.is_some()
    }

    /// Only pure ambient check-ins (when not manually forced) may opt out via `NOOP`.
    /// Daily briefs, finance nudges, and real alerts always deliver.
    pub fn allows_noop(&self, forced: bool) -> bool {
        if forced {
            return false;
        }
        self.ambient_context.is_some()
            && self.newly_failed_units.is_empty()
            && self.high_disk_mounts.is_empty()
            && self.unhealthy_containers.is_empty()
            && self.syncthing_conflicts.is_empty()
            && self.upcoming_events.is_empty()
            && self.daily_brief_snapshot.is_none()
            && !self.finance_nudge
    }

    pub fn summary_tags(&self) -> String {
        let mut tags = Vec::new();
        if !self.newly_failed_units.is_empty() {
            tags.push("systemd");
        }
        if !self.unhealthy_containers.is_empty() {
            tags.push("containers");
        }
        if !self.syncthing_conflicts.is_empty() {
            tags.push("syncthing");
        }
        if !self.high_disk_mounts.is_empty() {
            tags.push("disk");
        }
        if !self.upcoming_events.is_empty() {
            tags.push("calendar");
        }
        if self.daily_brief_snapshot.is_some() {
            tags.push("brief");
        }
        if self.finance_nudge {
            tags.push("finance");
        }
        if self.ambient_context.is_some() {
            tags.push("ambient");
        }
        tags.join(",")
    }

    pub fn build_prompt(&self, forced: bool) -> String {
        let mut sections = Vec::new();
        if !self.newly_failed_units.is_empty() {
            sections.push(format!(
                "Newly failed systemd units on sora:\n- {}",
                self.newly_failed_units.join("\n- ")
            ));
        }
        if !self.unhealthy_containers.is_empty() {
            sections.push(format!(
                "Stopped/unhealthy containers on sora:\n- {}",
                self.unhealthy_containers.join("\n- ")
            ));
        }
        if !self.syncthing_conflicts.is_empty() {
            sections.push(format!(
                "New Syncthing sync-conflict files in ~/sync:\n- {}",
                self.syncthing_conflicts.join("\n- ")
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
        if self.finance_nudge {
            sections.push(
                "Weekly/end-of-month finance check-in: remind Lucky gently to review his 3-bucket budget / Finanças Dekki when at the desktop (do NOT read secrets or mutate finances from Telegram)."
                    .into(),
            );
        }
        if let Some(amb) = &self.ambient_context {
            sections.push(format!("Ambient memory & recent activity context:\n{amb}"));
        }

        let noop_rule = if forced {
            "Lucky manually triggered /pulse now, so always reply with a crisp status summary (do NOT output NOOP)."
        } else if !self.allows_noop(false) {
            "Always send a crisp, natural message summarizing these updates/alerts (do NOT output NOOP)."
        } else {
            "This is your ambient check-in (already rate-limited to every ~6h). Lucky wants you to feel alive — pick one recent session, open Obsidian Inbox note, or loose thread and send a natural 1–3 line follow-up or check-in. Only reply with the exact single word NOOP if there is literally no useful context at all."
        };

        format!(
            "You are running a READ-ONLY proactive background pulse for Lucky on Telegram.\n\
             Rules:\n\
             - Do NOT edit files, run mutating commands, touch secrets, or trigger sudo/pushes.\n\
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

    // 1. Failed systemd units
    if pulse.watches.systemd {
        let current_failed = collect_failed_units();
        for unit in &current_failed {
            if !pulse.last_failed_units.contains(unit) {
                sig.newly_failed_units.push(unit.clone());
            }
        }
        pulse.last_failed_units = current_failed;
    }

    // 2. Containers (Podman/Docker non-running containers)
    if pulse.watches.containers {
        let current_bad = collect_unhealthy_containers();
        for c in &current_bad {
            if !pulse.last_container_alerts.contains(c) {
                sig.unhealthy_containers.push(c.clone());
            }
        }
        pulse.last_container_alerts = current_bad;
    }

    // 3. Syncthing conflicts in ~/sync
    if pulse.watches.syncthing {
        let conflicts = collect_syncthing_conflicts();
        for c in &conflicts {
            if !pulse.last_syncthing_conflicts.contains(c) {
                sig.syncthing_conflicts.push(c.clone());
            }
        }
        pulse.last_syncthing_conflicts = conflicts;
    }

    // 4. Disk usage >= 85%
    if pulse.watches.disk {
        let current_disk = collect_high_disk();
        for entry in &current_disk {
            if !pulse.last_disk_alerts.contains(entry) {
                sig.high_disk_mounts.push(entry.clone());
            }
        }
        pulse.last_disk_alerts = current_disk;
    }

    // 5. Upcoming calendar events (next 45m)
    if pulse.watches.calendar {
        let upcoming = collect_upcoming_calendar();
        for ev in &upcoming {
            if !pulse.last_calendar_alerts.contains(ev) {
                sig.upcoming_events.push(ev.clone());
            }
        }
        pulse.last_calendar_alerts = upcoming;
    }

    let date_info = local_date_info();

    // 6. Daily brief (once/day after 09:00 local time, or when forced via /pulse now)
    let want_brief = if forced {
        true
    } else if pulse.watches.brief
        && let Some((ref today, hour, _, _)) = date_info
    {
        hour >= 9 && pulse.last_brief_date.as_deref() != Some(today.as_str())
    } else {
        false
    };
    if want_brief {
        if let Some((ref today, _, _, _)) = date_info {
            pulse.last_brief_date = Some(today.clone());
        }
        sig.daily_brief_snapshot = Some(collect_today_snapshot());
    }

    // 7. Weekly/end-of-month finance nudge (Sunday or day >= 28, once per ISO week)
    if pulse.watches.finance
        && let Some((_, hour, dom, ref iso_week)) = date_info
        && hour >= 10
        && pulse.last_finance_week.as_deref() != Some(iso_week.as_str())
    {
        let is_sunday = local_wday_hms().is_some_and(|(wd, _, _, _)| wd == 0);
        if is_sunday || dom >= 28 {
            pulse.last_finance_week = Some(iso_week.clone());
            sig.finance_nudge = true;
        }
    }

    // 8. Memory-aware ambient check-in (at most once every 6h if Lucky quiet >= 1h)
    let since_ambient = now.saturating_sub(pulse.last_ambient_ts);
    let since_user = now.saturating_sub(last_user_activity_unix);
    if pulse.watches.ambient
        && !forced
        && !sig.has_anything()
        && since_ambient >= 6 * 3600
        && since_user >= 3600
    {
        pulse.last_ambient_ts = now;
        sig.ambient_context = Some(collect_ambient_memory_snapshot(now));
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

fn collect_unhealthy_containers() -> BTreeSet<String> {
    let mut bad = BTreeSet::new();
    let Ok(out) = Command::new("podman")
        .args(["ps", "-a", "--format", "{{.Names}}\t{{.Status}}"])
        .output()
    else {
        return bad;
    };
    if !out.status.success() {
        return bad;
    }
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        if let Some((name, status)) = line.split_once('\t') {
            let low = status.to_ascii_lowercase();
            if low.contains("unhealthy") || low.contains("restarting") {
                bad.insert(format!("{name}: {status}"));
            }
        }
    }
    bad
}

fn collect_syncthing_conflicts() -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return found;
    };
    let sync_dir = home.join("sync");
    if !sync_dir.is_dir() {
        return found;
    }
    if let Ok(out) = Command::new("find")
        .arg(&sync_dir)
        .args(["-maxdepth", "4", "-name", "*sync-conflict*"])
        .output()
        && out.status.success()
    {
        for line in String::from_utf8_lossy(&out.stdout).lines().take(10) {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                let rel = trimmed
                    .strip_prefix(&sync_dir.to_string_lossy().to_string())
                    .unwrap_or(trimmed)
                    .trim_start_matches('/');
                found.insert(rel.to_string());
            }
        }
    }
    found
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

fn collect_ambient_memory_snapshot(now: u64) -> String {
    let mut parts = Vec::new();
    let cutoff = now.saturating_sub(24 * 3600);

    // Recent session titles from last 24h
    let mut recent_titles = Vec::new();
    for backend in [Backend::Agy, Backend::Pi] {
        for s in list_recent_sessions(backend, 5) {
            if s.sort_ts >= cutoff {
                recent_titles.push(format!("[{backend}:{}] {}", s.workspace_label(), s.preview));
            }
        }
    }
    if !recent_titles.is_empty() {
        parts.push(format!(
            "Recent sessions (last 24h):\n- {}",
            recent_titles.join("\n- ")
        ));
    }

    // Obsidian Ciel Inbox notes
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        let inbox = home.join("sync/geral/Obsidian/Ciel/Inbox");
        if let Ok(entries) = fs::read_dir(&inbox) {
            let mut notes = Vec::new();
            for entry in entries.flatten().take(8) {
                let p = entry.path();
                if p.extension().and_then(|e| e.to_str()) == Some("md")
                    && let Some(name) = p.file_name().and_then(|n| n.to_str())
                {
                    let snippet = fs::read_to_string(&p)
                        .ok()
                        .map(|c| {
                            c.lines()
                                .map(str::trim)
                                .filter(|l| !l.is_empty() && !l.starts_with("---"))
                                .take(2)
                                .collect::<Vec<_>>()
                                .join(" ")
                        })
                        .unwrap_or_default();
                    notes.push(format!("{name}: {snippet}"));
                }
            }
            if !notes.is_empty() {
                parts.push(format!("Ciel Obsidian Inbox:\n- {}", notes.join("\n- ")));
            }
        }
    }

    if parts.is_empty() {
        "No recent Inbox notes or 24h sessions found.".into()
    } else {
        parts.join("\n\n")
    }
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

    let conflicts = collect_syncthing_conflicts();
    if !conflicts.is_empty() {
        let list: Vec<&str> = conflicts.iter().map(String::as_str).collect();
        parts.push(format!("Syncthing conflicts: {}", list.join(", ")));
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
    fn parse_reminder_args_supports_relative_and_recurring() {
        let now = 1_700_000_000;
        let (due, note, rep) = parse_reminder_args("30m check print", now).unwrap();
        assert_eq!(due, now + 1800);
        assert_eq!(note, "check print");
        assert_eq!(rep, None);

        let (due2, note2, rep2) = parse_reminder_args("every 2h drink water", now).unwrap();
        assert_eq!(due2, now + 7200);
        assert_eq!(note2, "drink water");
        assert_eq!(rep2, Some(RepeatSchedule::Interval { secs: 7200 }));

        let (_, note3, rep3) = parse_reminder_args("daily 09:30 morning standup", now).unwrap();
        assert_eq!(note3, "morning standup");
        assert_eq!(
            rep3,
            Some(RepeatSchedule::Daily {
                hour: 9,
                minute: 30
            })
        );

        let (_, note4, rep4) = parse_reminder_args("every mon 09:00 weekly review", now).unwrap();
        assert_eq!(note4, "weekly review");
        assert_eq!(
            rep4,
            Some(RepeatSchedule::Weekly {
                weekday: 1,
                hour: 9,
                minute: 0
            })
        );

        assert!(parse_reminder_args("bogus hi", now).is_err());
        assert!(parse_reminder_args("30m", now).is_err());
    }

    #[test]
    fn pulse_state_reschedules_recurring_and_toggles_watches() {
        let mut st = PulseState::default();
        st.reminders.push(Reminder {
            id: "r1".into(),
            due_unix: 100,
            note: "water".into(),
            repeat: Some(RepeatSchedule::Interval { secs: 600 }),
        });

        let due = st.pop_due_reminders(150);
        assert_eq!(due.len(), 1);
        assert_eq!(st.reminders.len(), 1);
        assert_eq!(st.reminders[0].due_unix, 750);

        let (name, val) = st.watches.toggle("disk").unwrap();
        assert_eq!(name, "disk");
        assert!(!val);
    }

    #[test]
    fn allows_noop_only_for_unforced_ambient_only_signals() {
        let ambient_only = PulseSignals {
            ambient_context: Some("recent chats".into()),
            ..Default::default()
        };
        assert!(ambient_only.allows_noop(false));
        assert!(!ambient_only.allows_noop(true));
        assert_eq!(ambient_only.summary_tags(), "ambient");

        let daily_brief = PulseSignals {
            daily_brief_snapshot: Some("Systemd: 0 failed".into()),
            ..Default::default()
        };
        assert!(!daily_brief.allows_noop(false));
        assert!(
            daily_brief
                .build_prompt(false)
                .contains("do NOT output NOOP")
        );
        assert_eq!(daily_brief.summary_tags(), "brief");
    }
}

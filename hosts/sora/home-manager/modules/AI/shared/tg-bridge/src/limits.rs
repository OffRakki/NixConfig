use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Deserialize;

const STALE_SECS: i64 = 900;
const SHORT_DESC_MAX_CHARS: usize = 120;

#[derive(Debug, Deserialize)]
struct UsageCacheFile {
    #[serde(rename = "lastGood")]
    last_good: Option<UsageSnapshot>,
}

#[derive(Debug, Deserialize)]
struct UsageSnapshot {
    #[serde(rename = "fetchedAt")]
    fetched_at: Option<f64>,
    usage: Option<UsagePayload>,
}

#[derive(Debug, Deserialize)]
struct UsagePayload {
    #[serde(default)]
    windows: Vec<UsageWindow>,
    #[serde(default)]
    groups: Vec<UsageGroup>,
}

#[derive(Debug, Deserialize)]
struct UsageGroup {
    id: Option<String>,
    #[serde(default)]
    windows: Vec<UsageWindow>,
}

#[derive(Debug, Deserialize)]
struct UsageWindow {
    label: Option<String>,
    #[serde(rename = "usedPercent")]
    used_percent: Option<f64>,
    #[serde(rename = "resetAt")]
    reset_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimitsStatus {
    /// Compact single-line text for Telegram `setMyShortDescription` (<= 120 chars).
    pub short_description: String,
    /// Multi-line text for the silently pinned status message (line 1 = pinned bar preview).
    pub pinned_text: String,
}

#[derive(Debug, Clone)]
struct RenderedWindow {
    short_label: String,
    pct: Option<u8>,
    reset_eta: Option<String>,
}

#[derive(Debug, Clone)]
struct ProviderSummary {
    short_name: &'static str,
    detail_name: &'static str,
    windows: Vec<RenderedWindow>,
    stale: bool,
}

pub fn default_cache_dir() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME") {
        let p = PathBuf::from(xdg);
        if !p.as_os_str().is_empty() {
            return Some(p.join("noctalia"));
        }
    }
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache/noctalia"))
}

pub fn read_limits_status() -> Option<LimitsStatus> {
    let dir = default_cache_dir()?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    read_limits_status_from_dir(&dir, now)
}

pub fn read_limits_status_from_dir(dir: &Path, now_unix: i64) -> Option<LimitsStatus> {
    let mut providers = Vec::new();

    if let Some(agy) = parse_provider_file(
        &dir.join("antigravity-usage.json"),
        "Agy",
        "Agy (Gemini)",
        Some("gemini"),
        now_unix,
    ) {
        providers.push(agy);
    }

    if let Some(oai) = parse_provider_file(
        &dir.join("openai-usage.json"),
        "OAI",
        "OpenAI",
        None,
        now_unix,
    ) {
        providers.push(oai);
    }

    if providers.is_empty() {
        return None;
    }

    let compact_parts: Vec<String> = providers
        .iter()
        .map(|p| {
            let wins: Vec<String> = p
                .windows
                .iter()
                .map(|w| match w.pct {
                    Some(pct) => format!("{} {pct}%", w.short_label),
                    None => format!("{} —", w.short_label),
                })
                .collect();
            format!("{} {}", p.short_name, wins.join(" · "))
        })
        .collect();

    let compact_line = compact_parts.join(" | ");
    let short_description = truncate_chars(&compact_line, SHORT_DESC_MAX_CHARS);

    let mut pin_lines = Vec::with_capacity(providers.len() + 1);
    pin_lines.push(format!("⚡ {compact_line}"));
    for p in &providers {
        let wins: Vec<String> = p
            .windows
            .iter()
            .map(|w| match (w.pct, w.reset_eta.as_deref()) {
                (Some(pct), Some(eta)) => format!("{} {pct}% (↻ {eta})", w.short_label),
                (Some(pct), None) => format!("{} {pct}%", w.short_label),
                (None, _) => format!("{} reset", w.short_label),
            })
            .collect();
        let stale_suffix = if p.stale { " [stale]" } else { "" };
        pin_lines.push(format!(
            "• {}: {}{}",
            p.detail_name,
            wins.join(" · "),
            stale_suffix
        ));
    }

    Some(LimitsStatus {
        short_description,
        pinned_text: pin_lines.join("\n"),
    })
}

fn parse_provider_file(
    path: &Path,
    short_name: &'static str,
    detail_name: &'static str,
    preferred_group_id: Option<&str>,
    now_unix: i64,
) -> Option<ProviderSummary> {
    let raw = fs::read_to_string(path).ok()?;
    let file: UsageCacheFile = serde_json::from_str(&raw).ok()?;
    let snap = file.last_good?;
    let usage = snap.usage?;

    let raw_windows: &[UsageWindow] = if let Some(group_id) = preferred_group_id
        && !usage.groups.is_empty()
    {
        usage
            .groups
            .iter()
            .find(|g| g.id.as_deref() == Some(group_id))
            .map(|g| g.windows.as_slice())
            .unwrap_or(&[])
    } else {
        usage.windows.as_slice()
    };

    if raw_windows.is_empty() {
        return None;
    }

    let fetched_secs = snap.fetched_at.map(|ms| (ms / 1000.0) as i64).unwrap_or(0);
    let stale = fetched_secs > 0 && now_unix.saturating_sub(fetched_secs) > STALE_SECS;

    let windows = raw_windows
        .iter()
        .map(|w| render_window(w, now_unix))
        .collect();

    Some(ProviderSummary {
        short_name,
        detail_name,
        windows,
        stale,
    })
}

fn render_window(window: &UsageWindow, now_unix: i64) -> RenderedWindow {
    let label = window.label.as_deref().unwrap_or("?");
    let short_label = match label.to_ascii_lowercase().as_str() {
        "week" | "weekly" => "W".to_string(),
        _ => label.to_string(),
    };

    let reset_unix = window.reset_at.as_deref().and_then(parse_iso8601_utc);
    if let Some(reset) = reset_unix
        && reset <= now_unix
    {
        return RenderedWindow {
            short_label,
            pct: None,
            reset_eta: None,
        };
    }

    let pct = window.used_percent.unwrap_or(0.0).clamp(0.0, 100.0).round() as u8;
    let reset_eta = reset_unix.map(|r| format_duration(r.saturating_sub(now_unix)));

    RenderedWindow {
        short_label,
        pct: Some(pct),
        reset_eta,
    }
}

fn format_duration(secs: i64) -> String {
    if secs <= 0 {
        return "now".into();
    }
    let d = secs / 86_400;
    let h = (secs % 86_400) / 3_600;
    let m = (secs % 3_600) / 60;
    if d > 0 {
        format!("{d}d{h}h")
    } else if h > 0 {
        format!("{h}h{m}m")
    } else {
        format!("{m}m")
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let cut: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{cut}…")
}

/// Parse an RFC3339/ISO-8601 UTC timestamp like `2026-11-26T20:17:24.000Z` into unix seconds.
fn parse_iso8601_utc(s: &str) -> Option<i64> {
    let core = s.trim().strip_suffix('Z')?;
    let (date_part, time_part) = core.split_once('T')?;
    let mut d_iter = date_part.split('-');
    let year: i64 = d_iter.next()?.parse().ok()?;
    let month: u32 = d_iter.next()?.parse().ok()?;
    let day: u32 = d_iter.next()?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }

    let time_no_frac = time_part.split('.').next()?;
    let mut t_iter = time_no_frac.split(':');
    let hour: i64 = t_iter.next()?.parse().ok()?;
    let min: i64 = t_iter.next()?.parse().ok()?;
    let sec: i64 = t_iter.next()?.parse().ok()?;
    if !(0..24).contains(&hour) || !(0..60).contains(&min) || !(0..60).contains(&sec) {
        return None;
    }

    let days = days_from_civil(year, month, day);
    Some(days * 86_400 + hour * 3_600 + min * 60 + sec)
}

/// Howard Hinnant's civil-from-days inverse: days since 1970-01-01.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400; // [0, 399]
    let m = i64::from(month);
    let d = i64::from(day);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_iso8601_utc_accurately() {
        assert_eq!(parse_iso8601_utc("1970-01-01T00:00:00.000Z"), Some(0));
        assert_eq!(
            parse_iso8601_utc("2026-11-26T20:17:24.000Z"),
            Some(1_795_724_244)
        );
        assert_eq!(parse_iso8601_utc("invalid"), None);
    }

    #[test]
    fn formats_both_providers_and_handles_reset() {
        let dir = std::env::temp_dir().join(format!("tg-limits-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();

        let now = 1_795_706_300i64;
        fs::write(
            dir.join("antigravity-usage.json"),
            r#"{"lastGood":{"fetchedAt":1795706248682,"usage":{"provider":"antigravity","groups":[{"id":"gemini","name":"Gemini Models","windows":[{"label":"5h","usedPercent":26.1,"resetAt":"2026-11-26T18:25:11.000Z"},{"label":"weekly","usedPercent":15.7,"resetAt":"2026-12-03T08:25:11.000Z"}]}]}}}"#,
        )
        .unwrap();
        fs::write(
            dir.join("openai-usage.json"),
            r#"{"lastGood":{"fetchedAt":1795706244116,"usage":{"provider":"openai","windows":[{"label":"5h","usedPercent":12.4,"resetAt":"2026-11-26T20:17:24.000Z"},{"label":"weekly","usedPercent":0,"resetAt":"1970-01-01T00:00:00.000Z"}]}}}"#,
        )
        .unwrap();

        let status = read_limits_status_from_dir(&dir, now).expect("limits status");
        assert_eq!(
            status.short_description,
            "Agy 5h 26% · W 16% | OAI 5h 12% · W —"
        );
        assert!(status.short_description.chars().count() <= SHORT_DESC_MAX_CHARS);
        assert!(
            status
                .pinned_text
                .starts_with("⚡ Agy 5h 26% · W 16% | OAI 5h 12% · W —\n")
        );
        assert!(status.pinned_text.contains("• Agy (Gemini): 5h 26% (↻"));
        assert!(status.pinned_text.contains("• OpenAI: 5h 12% (↻"));
        assert!(status.pinned_text.contains("W reset"));

        let _ = fs::remove_dir_all(&dir);
    }
}

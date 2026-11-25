use crate::state::{Backend, BridgeState};
use serde::Deserialize;
use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
    pub id: String,
    pub backend: Backend,
    pub workdir: Option<PathBuf>,
    pub preview: String,
    pub sort_ts: u64,
}

impl SessionInfo {
    pub fn short_id(&self) -> &str {
        self.id.get(..8).unwrap_or(&self.id)
    }

    pub fn workspace_label(&self) -> String {
        self.workdir
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "-".into())
    }
}

pub fn list_recent_sessions(backend: Backend, limit: usize) -> Vec<SessionInfo> {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return Vec::new();
    };
    match backend {
        Backend::Agy => {
            let db_path = home.join(".gemini/antigravity-cli/conversation_summaries.db");
            let from_db = list_agy_sessions_from_db(&db_path, limit);
            if !from_db.is_empty() {
                return from_db;
            }
            let path = home.join(".gemini/antigravity-cli/history.jsonl");
            list_agy_sessions(&path, limit)
        }
        Backend::Pi => {
            let dir = home.join(".pi/agent/sessions");
            list_pi_sessions(&dir, limit)
        }
    }
}

pub fn search_sessions(backend: Backend, query: Option<&str>, limit: usize) -> Vec<SessionInfo> {
    let scan_limit = if query.is_some() { 200 } else { limit };
    let mut sessions = list_recent_sessions(backend, scan_limit);
    filter_sessions_by_query(&mut sessions, query);
    sessions.truncate(limit);
    sessions
}

pub fn list_favorite_sessions(
    favorites: &BTreeSet<String>,
    query: Option<&str>,
) -> Vec<SessionInfo> {
    if favorites.is_empty() {
        return Vec::new();
    }
    let mut all = list_recent_sessions(Backend::Agy, 200);
    all.extend(list_recent_sessions(Backend::Pi, 200));

    let mut matched: Vec<SessionInfo> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for info in all {
        let key = BridgeState::fav_key(info.backend, &info.id);
        if favorites.contains(&key) {
            seen.insert(key);
            matched.push(info);
        }
    }

    // Keep starred sessions visible even if they aged out of the recent scan.
    for key in favorites {
        if seen.contains(key) {
            continue;
        }
        if let Some((b_str, id)) = key.split_once(':')
            && let Some(backend) = Backend::parse(b_str)
        {
            matched.push(SessionInfo {
                id: id.to_string(),
                backend,
                workdir: None,
                preview: "(saved favorite)".into(),
                sort_ts: 0,
            });
        }
    }

    filter_sessions_by_query(&mut matched, query);
    matched.sort_by_key(|s| std::cmp::Reverse(s.sort_ts));
    matched
}

pub fn filter_sessions_by_query(sessions: &mut Vec<SessionInfo>, query: Option<&str>) {
    let Some(q) = query.map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    let needle = q.to_ascii_lowercase();
    sessions.retain(|s| {
        s.preview.to_ascii_lowercase().contains(&needle)
            || s.workspace_label().to_ascii_lowercase().contains(&needle)
            || s.id.to_ascii_lowercase().contains(&needle)
            || s.backend.to_string().contains(&needle)
    });
}

#[derive(Deserialize)]
struct AgySummaryRow {
    conversation_id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    preview: String,
    #[serde(default)]
    workspace_uris: String,
    #[serde(default)]
    sort_ts: u64,
}

fn list_agy_sessions_from_db(db_path: &Path, limit: usize) -> Vec<SessionInfo> {
    if !db_path.is_file() {
        return Vec::new();
    }
    let sql = format!(
        "SELECT conversation_id, title, preview, workspace_uris, \
         COALESCE(CAST(strftime('%s', substr(last_modified_time, 1, 19)) AS INTEGER), 0) AS sort_ts \
         FROM conversation_summaries \
         WHERE COALESCE(parent_conversation_id, '') = '' AND COALESCE(killed, 0) = 0 \
         ORDER BY last_modified_time DESC \
         LIMIT {limit};"
    );
    let Ok(output) = Command::new("sqlite3")
        .arg("-readonly")
        .arg("-json")
        .arg(db_path)
        .arg(sql)
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let Ok(rows) = serde_json::from_slice::<Vec<AgySummaryRow>>(&output.stdout) else {
        return Vec::new();
    };

    rows.into_iter()
        .filter(|r| !r.conversation_id.trim().is_empty())
        .map(|r| {
            let label = if !r.title.trim().is_empty() {
                compact_preview(&r.title, 60)
            } else {
                compact_preview(&r.preview, 60)
            };
            let workdir = parse_first_workspace_uri(&r.workspace_uris);
            SessionInfo {
                id: r.conversation_id,
                backend: Backend::Agy,
                workdir,
                preview: label,
                sort_ts: r.sort_ts,
            }
        })
        .collect()
}

fn parse_first_workspace_uri(raw: &str) -> Option<PathBuf> {
    let uris: Vec<String> = serde_json::from_str(raw).ok()?;
    let first = uris.into_iter().find(|u| !u.trim().is_empty())?;
    let path = first.strip_prefix("file://").unwrap_or(&first);
    Some(PathBuf::from(path))
}

#[derive(Deserialize)]
struct AgyHistoryLine {
    #[serde(rename = "conversationId")]
    conversation_id: Option<String>,
    display: Option<String>,
    timestamp: Option<u64>,
    workspace: Option<String>,
}

pub fn list_agy_sessions(history_path: &Path, limit: usize) -> Vec<SessionInfo> {
    let Ok(file) = File::open(history_path) else {
        return Vec::new();
    };

    let mut by_id: HashMap<String, SessionInfo> = HashMap::new();
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let Ok(entry) = serde_json::from_str::<AgyHistoryLine>(&line) else {
            continue;
        };
        let Some(id) = entry.conversation_id.filter(|s| !s.trim().is_empty()) else {
            continue;
        };
        let ts = entry.timestamp.unwrap_or(0);
        let replace = by_id.get(&id).is_none_or(|prev| ts >= prev.sort_ts);
        if replace {
            let preview = compact_preview(entry.display.as_deref().unwrap_or(""), 52);
            let workdir = entry
                .workspace
                .filter(|w| !w.trim().is_empty())
                .map(PathBuf::from);
            by_id.insert(
                id.clone(),
                SessionInfo {
                    id,
                    backend: Backend::Agy,
                    workdir,
                    preview,
                    sort_ts: ts,
                },
            );
        }
    }

    let mut sessions: Vec<SessionInfo> = by_id.into_values().collect();
    sessions.sort_by_key(|s| std::cmp::Reverse(s.sort_ts));
    sessions.truncate(limit);
    sessions
}

pub fn list_pi_sessions(sessions_root: &Path, limit: usize) -> Vec<SessionInfo> {
    let mut files: Vec<(u64, PathBuf)> = Vec::new();
    collect_jsonl_files(sessions_root, 0, &mut files);
    files.sort_by_key(|f| std::cmp::Reverse(f.0));

    let mut results = Vec::new();
    for (mtime, path) in files {
        if results.len() >= limit {
            break;
        }
        if let Some(info) = parse_pi_session_file(&path, mtime) {
            results.push(info);
        }
    }
    results
}

fn collect_jsonl_files(dir: &Path, depth: usize, out: &mut Vec<(u64, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            // Pi stores top-level sessions at depth 1 (<root>/<workspace-slug>/*.jsonl);
            // deeper subdirectories are subagent runs.
            if depth < 1 {
                collect_jsonl_files(&path, depth + 1, out);
            }
        } else if path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
            let mtime = entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            out.push((mtime, path));
        }
    }
}

fn parse_pi_session_file(path: &Path, mtime: u64) -> Option<SessionInfo> {
    let file = File::open(path).ok()?;
    let mut id: Option<String> = None;
    let mut workdir: Option<PathBuf> = None;
    let mut session_name: Option<String> = None;
    let mut first_prompt: Option<String> = None;

    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        match val.get("type").and_then(|v| v.as_str()) {
            Some("session") => {
                id = val.get("id").and_then(|v| v.as_str()).map(str::to_string);
                workdir = val
                    .get("cwd")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from);
            }
            Some("session_info") => {
                if let Some(name) = val
                    .get("name")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    session_name = Some(compact_preview(name, 60));
                }
            }
            Some("message") if first_prompt.is_none() => {
                let msg = val.get("message");
                if msg.and_then(|m| m.get("role")).and_then(|r| r.as_str()) == Some("user")
                    && let Some(text) = extract_pi_message_text(msg.and_then(|m| m.get("content")))
                {
                    first_prompt = Some(compact_preview(&text, 60));
                }
            }
            _ => {}
        }
    }

    Some(SessionInfo {
        id: id?,
        backend: Backend::Pi,
        workdir,
        preview: session_name
            .or(first_prompt)
            .unwrap_or_else(|| "(no prompt)".into()),
        sort_ts: mtime,
    })
}

fn extract_pi_message_text(content: Option<&serde_json::Value>) -> Option<String> {
    let content = content?;
    if let Some(s) = content.as_str() {
        return Some(s.to_string());
    }
    if let Some(arr) = content.as_array() {
        for item in arr {
            if item.get("type").and_then(|v| v.as_str()) == Some("text")
                && let Some(text) = item.get("text").and_then(|v| v.as_str())
            {
                return Some(text.to_string());
            }
        }
    }
    None
}

fn compact_preview(raw: &str, max_chars: usize) -> String {
    let single_line: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if single_line.is_empty() {
        return "(empty)".into();
    }
    if single_line.chars().count() <= max_chars {
        return single_line;
    }
    let truncated: String = single_line
        .chars()
        .take(max_chars.saturating_sub(1))
        .collect();
    format!("{truncated}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_agy_sessions_deduplicates_and_orders_newest_first() {
        let dir = std::env::temp_dir().join(format!("tg-bridge-agy-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("history.jsonl");
        let content = concat!(
            "{\"display\":\"older prompt\",\"timestamp\":100,\"workspace\":\"/tmp/a\",\"conversationId\":\"conv-1\"}\n",
            "{\"display\":\"second chat\",\"timestamp\":200,\"workspace\":\"/tmp/b\",\"conversationId\":\"conv-2\"}\n",
            "{\"display\":\"newer prompt in conv 1\",\"timestamp\":300,\"workspace\":\"/tmp/a\",\"conversationId\":\"conv-1\"}\n",
        );
        fs::write(&path, content).unwrap();

        let list = list_agy_sessions(&path, 8);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, "conv-1");
        assert_eq!(list[0].preview, "newer prompt in conv 1");
        assert_eq!(list[1].id, "conv-2");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_pi_sessions_parses_header_and_first_user_prompt() {
        let dir = std::env::temp_dir().join(format!("tg-bridge-pi-{}", uuid::Uuid::new_v4()));
        let sub = dir.join("--home-rakki-Projects-demo--");
        fs::create_dir_all(&sub).unwrap();
        let file = sub.join("2026-11-20_sess-1.jsonl");
        let content = concat!(
            "{\"type\":\"session\",\"version\":3,\"id\":\"01a1fa15-1111\",\"cwd\":\"/home/rakki/Projects/demo\"}\n",
            "{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"fix the\\nbuild please\"}]}}\n",
        );
        fs::write(&file, content).unwrap();

        let list = list_pi_sessions(&dir, 8);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "01a1fa15-1111");
        assert_eq!(list[0].workspace_label(), "demo");
        assert_eq!(list[0].preview, "fix the build please");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn filter_sessions_by_query_matches_preview_workspace_and_id() {
        let mut list = vec![
            SessionInfo {
                id: "aaaa-1111".into(),
                backend: Backend::Agy,
                workdir: Some(PathBuf::from("/home/rakki/Projects/NixConfig")),
                preview: "telegram bridge setup".into(),
                sort_ts: 20,
            },
            SessionInfo {
                id: "bbbb-2222".into(),
                backend: Backend::Pi,
                workdir: Some(PathBuf::from("/home/rakki/Projects/BambuLab")),
                preview: "chess piece dimensions".into(),
                sort_ts: 10,
            },
        ];

        filter_sessions_by_query(&mut list, Some("nixconfig"));
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "aaaa-1111");
    }

    #[test]
    fn pi_session_prefers_latest_session_info_name() {
        let dir = std::env::temp_dir().join(format!("tg-pi-name-{}", uuid::Uuid::new_v4()));
        let sub = dir.join("--home-rakki--");
        fs::create_dir_all(&sub).unwrap();
        let file = sub.join("named.jsonl");
        fs::write(
            &file,
            concat!(
                r#"{"type":"session","id":"pi-named-1","cwd":"/home/rakki"}"#,
                "\n",
                r#"{"type":"message","message":{"role":"user","content":[{"type":"text","text":"initial prompt"}]}}"#,
                "\n",
                r#"{"type":"session_info","name":"Old Name"}"#,
                "\n",
                r#"{"type":"session_info","name":"Telegram Bridge Polish"}"#,
                "\n"
            ),
        )
        .unwrap();

        let list = list_pi_sessions(&dir, 5);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].preview, "Telegram Bridge Polish");

        let _ = fs::remove_dir_all(&dir);
    }
}

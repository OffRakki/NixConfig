use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    #[default]
    Agy,
    Pi,
}

impl Backend {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "agy" | "antigravity" => Some(Self::Agy),
            "pi" => Some(Self::Pi),
            _ => None,
        }
    }
}

impl fmt::Display for Backend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Agy => write!(f, "agy"),
            Self::Pi => write!(f, "pi"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BridgeState {
    #[serde(default)]
    pub backend: Backend,
    #[serde(default)]
    pub agy_conversation_id: Option<String>,
    #[serde(default)]
    pub pi_session_id: Option<String>,
    #[serde(default = "default_workdir")]
    pub workdir: PathBuf,
    #[serde(default)]
    pub last_update_id: Option<i64>,
}

fn default_workdir() -> PathBuf {
    std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join("Projects/NixConfig"))
        .filter(|p| p.is_dir())
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("/"))
}

impl Default for BridgeState {
    fn default() -> Self {
        Self {
            backend: Backend::Agy,
            agy_conversation_id: None,
            pi_session_id: None,
            workdir: default_workdir(),
            last_update_id: None,
        }
    }
}

impl BridgeState {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)
            .with_context(|| format!("failed to read state file {}", path.display()))?;
        let state: Self = serde_json::from_str(&raw)
            .with_context(|| format!("failed to parse state file {}", path.display()))?;
        Ok(state)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create state dir {}", parent.display()))?;
        }
        let tmp = path.with_extension("json.tmp");
        let body = serde_json::to_string_pretty(self)?;
        fs::write(&tmp, body)
            .with_context(|| format!("failed to write temp state file {}", tmp.display()))?;
        fs::rename(&tmp, path)
            .with_context(|| format!("failed to commit state file {}", path.display()))?;
        Ok(())
    }

    pub fn active_session(&self) -> Option<&str> {
        match self.backend {
            Backend::Agy => self.agy_conversation_id.as_deref(),
            Backend::Pi => self.pi_session_id.as_deref(),
        }
    }

    pub fn reset_active_session(&mut self) {
        match self.backend {
            Backend::Agy => self.agy_conversation_id = None,
            Backend::Pi => self.pi_session_id = None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_parse_accepts_expected_names() {
        assert_eq!(Backend::parse("agy"), Some(Backend::Agy));
        assert_eq!(Backend::parse("ANTIGRAVITY"), Some(Backend::Agy));
        assert_eq!(Backend::parse("pi"), Some(Backend::Pi));
        assert_eq!(Backend::parse("unknown"), None);
    }

    #[test]
    fn state_roundtrip_and_reset() {
        let dir = std::env::temp_dir().join(format!("tg-bridge-test-{}", uuid::Uuid::new_v4()));
        let path = dir.join("state.json");

        let state = BridgeState {
            backend: Backend::Agy,
            agy_conversation_id: Some("conv-123".into()),
            pi_session_id: Some("sess-456".into()),
            workdir: PathBuf::from("/tmp"),
            last_update_id: Some(99),
        };
        state.save(&path).expect("save state");

        let mut loaded = BridgeState::load(&path).expect("load state");
        assert_eq!(loaded.backend, Backend::Agy);
        assert_eq!(loaded.active_session(), Some("conv-123"));
        assert_eq!(loaded.last_update_id, Some(99));

        loaded.reset_active_session();
        assert_eq!(loaded.active_session(), None);
        assert_eq!(loaded.pi_session_id.as_deref(), Some("sess-456"));

        let _ = fs::remove_dir_all(&dir);
    }
}

use crate::telegram::{Message, TelegramClient};
use anyhow::{Context, Result, anyhow};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::process::Command;

const WHISPER_DEFAULT_NAME: &str = "ggml-small-q5_1.bin";
const WHISPER_DEFAULT_URL: &str =
    "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin";
const MAX_STORED_MEDIA_FILES: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment {
    pub file_id: String,
    pub kind: &'static str,
    pub file_name: Option<String>,
    pub mime_type: Option<String>,
    pub transcribe: bool,
    pub extra_note: Option<String>,
}

pub fn extract_attachment(msg: &Message) -> Option<Attachment> {
    if let Some(voice) = &msg.voice {
        return Some(Attachment {
            file_id: voice.file_id.clone(),
            kind: "voice message",
            file_name: Some("voice.ogg".into()),
            mime_type: voice.mime_type.clone().or_else(|| Some("audio/ogg".into())),
            transcribe: true,
            extra_note: None,
        });
    }
    if let Some(vn) = &msg.video_note {
        return Some(Attachment {
            file_id: vn.file_id.clone(),
            kind: "video note",
            file_name: Some("video_note.mp4".into()),
            mime_type: Some("video/mp4".into()),
            transcribe: true,
            extra_note: None,
        });
    }
    if let Some(audio) = &msg.audio {
        return Some(Attachment {
            file_id: audio.file_id.clone(),
            kind: "audio file",
            file_name: audio.file_name.clone(),
            mime_type: audio.mime_type.clone(),
            transcribe: true,
            extra_note: None,
        });
    }
    if let Some(photos) = &msg.photo
        && let Some(best) = photos.iter().max_by_key(|p| {
            p.file_size
                .unwrap_or(u64::from(p.width) * u64::from(p.height))
        })
    {
        return Some(Attachment {
            file_id: best.file_id.clone(),
            kind: "image",
            file_name: Some("photo.jpg".into()),
            mime_type: Some("image/jpeg".into()),
            transcribe: false,
            extra_note: None,
        });
    }
    if let Some(sticker) = &msg.sticker {
        let mut meta = Vec::new();
        if let Some(emoji) = sticker.emoji.as_deref().filter(|s| !s.is_empty()) {
            meta.push(format!("emoji: {emoji}"));
        }
        if let Some(set) = sticker.set_name.as_deref().filter(|s| !s.is_empty()) {
            meta.push(format!("set: \"{set}\""));
        }
        // Static stickers are .webp images; animated (.tgs) and video (.webm) stickers
        // use their static thumbnail when available so vision models can inspect them directly.
        let (file_id, file_name, mime_type) = if sticker.is_animated || sticker.is_video {
            if let Some(thumb) = &sticker.thumbnail {
                meta.push(if sticker.is_animated {
                    "animated sticker preview frame".into()
                } else {
                    "video sticker preview frame".into()
                });
                (
                    thumb.file_id.clone(),
                    Some("sticker_thumb.webp".into()),
                    Some("image/webp".into()),
                )
            } else if sticker.is_video {
                (
                    sticker.file_id.clone(),
                    Some("sticker.webm".into()),
                    Some("video/webm".into()),
                )
            } else {
                (
                    sticker.file_id.clone(),
                    Some("sticker.tgs".into()),
                    Some("application/x-tgsticker".into()),
                )
            }
        } else {
            (
                sticker.file_id.clone(),
                Some("sticker.webp".into()),
                Some("image/webp".into()),
            )
        };
        let extra_note = if meta.is_empty() {
            None
        } else {
            Some(meta.join(", "))
        };
        return Some(Attachment {
            file_id,
            kind: "sticker",
            file_name,
            mime_type,
            transcribe: false,
            extra_note,
        });
    }
    if let Some(doc) = &msg.document {
        return Some(Attachment {
            file_id: doc.file_id.clone(),
            kind: "file",
            file_name: doc.file_name.clone(),
            mime_type: doc.mime_type.clone(),
            transcribe: false,
            extra_note: None,
        });
    }
    if let Some(video) = &msg.video {
        return Some(Attachment {
            file_id: video.file_id.clone(),
            kind: "video",
            file_name: video.file_name.clone().or_else(|| Some("video.mp4".into())),
            mime_type: video.mime_type.clone(),
            transcribe: false,
            extra_note: None,
        });
    }
    None
}

pub async fn download_attachment(
    tg: &TelegramClient,
    state_dir: &Path,
    att: &Attachment,
) -> Result<PathBuf> {
    let tg_file = tg.get_file(&att.file_id).await?;
    let remote_path = tg_file.file_path.ok_or_else(|| {
        anyhow!(
            "Telegram did not return a downloadable file_path (file may exceed 20 MB Bot API limit)"
        )
    })?;

    let media_dir = state_dir.join("media");
    fs::create_dir_all(&media_dir)
        .with_context(|| format!("failed to create media dir {}", media_dir.display()))?;

    let base_name = att
        .file_name
        .as_deref()
        .or_else(|| Path::new(&remote_path).file_name().and_then(|n| n.to_str()))
        .unwrap_or("attachment.bin");
    let safe_name = sanitize_filename(base_name);

    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let uniq = &uuid::Uuid::new_v4().to_string()[..8];
    let dest = media_dir.join(format!("{ts_ms}_{uniq}_{safe_name}"));

    tg.download_file(&remote_path, &dest).await?;
    prune_old_media(&media_dir, MAX_STORED_MEDIA_FILES);
    Ok(dest)
}

pub async fn transcribe_audio(
    audio_path: &Path,
    state_dir: &Path,
    tg: &TelegramClient,
    chat_id: i64,
) -> Result<String> {
    let model = ensure_whisper_model(state_dir, tg, chat_id).await?;

    let wav_path = std::env::temp_dir().join(format!("tg-bridge-{}.wav", uuid::Uuid::new_v4()));
    let ff = Command::new("ffmpeg")
        .args(["-y", "-loglevel", "error", "-i"])
        .arg(audio_path)
        .args(["-ar", "16000", "-ac", "1", "-c:a", "pcm_s16le"])
        .arg(&wav_path)
        .output()
        .await
        .context("failed to spawn ffmpeg (is ffmpeg on PATH?)")?;

    if !ff.status.success() {
        let _ = fs::remove_file(&wav_path);
        let stderr = String::from_utf8_lossy(&ff.stderr);
        return Err(anyhow!("ffmpeg conversion failed: {}", stderr.trim()));
    }

    let out = Command::new("whisper-cli")
        .arg("-m")
        .arg(&model)
        .arg("-f")
        .arg(&wav_path)
        .args(["-l", "auto", "--no-timestamps", "--no-prints"])
        .output()
        .await
        .context("failed to spawn whisper-cli (is whisper-cpp on PATH?)");

    let _ = fs::remove_file(&wav_path);
    let out = out?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(anyhow!("whisper-cli failed: {}", stderr.trim()));
    }

    let raw = String::from_utf8_lossy(&out.stdout);
    let cleaned = clean_whisper_output(&raw);
    if cleaned.is_empty() {
        return Err(anyhow!("whisper-cli returned empty transcription"));
    }
    Ok(cleaned)
}

async fn ensure_whisper_model(
    state_dir: &Path,
    tg: &TelegramClient,
    chat_id: i64,
) -> Result<PathBuf> {
    if let Some(found) = find_whisper_model(state_dir) {
        return Ok(found);
    }

    let models_dir = state_dir.join("models");
    fs::create_dir_all(&models_dir)
        .with_context(|| format!("failed to create models dir {}", models_dir.display()))?;
    let dest = models_dir.join(WHISPER_DEFAULT_NAME);

    let _ = tg
        .send_message(
            chat_id,
            "Downloading Whisper model (first voice note only, ~190 MB)...",
            true,
        )
        .await;

    let http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(300))
        .build()?;
    let resp = http
        .get(WHISPER_DEFAULT_URL)
        .send()
        .await
        .context("failed to download Whisper model")?;
    if !resp.status().is_success() {
        return Err(anyhow!(
            "Whisper model download failed with HTTP {}",
            resp.status()
        ));
    }
    let bytes = resp
        .bytes()
        .await
        .context("failed reading Whisper model bytes")?;

    let tmp = dest.with_extension("bin.part");
    fs::write(&tmp, &bytes)
        .with_context(|| format!("failed writing Whisper model to {}", tmp.display()))?;
    fs::rename(&tmp, &dest)
        .with_context(|| format!("failed finalizing Whisper model at {}", dest.display()))?;

    Ok(dest)
}

fn find_whisper_model(state_dir: &Path) -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("TG_BRIDGE_WHISPER_MODEL") {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return Some(p);
        }
    }

    let mut candidates = vec![state_dir.join("models").join(WHISPER_DEFAULT_NAME)];
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        let shared = home.join(".local/share/whisper-cpp");
        candidates.push(shared.join("ggml-large-v3-turbo-q5_0.bin"));
        candidates.push(shared.join("ggml-small-q5_1.bin"));
        candidates.push(shared.join("ggml-small.bin"));
        candidates.push(shared.join("ggml-base.bin"));
        candidates.push(
            home.join(".local/share/antigravity-voice")
                .join(WHISPER_DEFAULT_NAME),
        );
    }

    candidates.into_iter().find(|p| p.is_file())
}

pub fn build_media_prompt(
    caption: Option<&str>,
    kind: &str,
    saved_path: &Path,
    mime_type: Option<&str>,
    transcript: Option<&str>,
    extra_note: Option<&str>,
) -> String {
    let mut details = Vec::new();
    if let Some(m) = mime_type {
        details.push(format!("mime: {m}"));
    }
    if let Some(note) = extra_note.filter(|s| !s.trim().is_empty()) {
        details.push(note.to_string());
    }
    let detail_suffix = if details.is_empty() {
        String::new()
    } else {
        format!(" ({})", details.join("; "))
    };
    let caption_clean = caption.map(str::trim).filter(|s| !s.is_empty());

    if let Some(text) = transcript {
        let mut out = String::new();
        if let Some(cap) = caption_clean {
            out.push_str(cap);
            out.push_str("\n\n");
        }
        out.push_str(text);
        out.push_str(&format!(
            "\n\n[Transcribed from Telegram {kind} saved at {}{detail_suffix}]",
            saved_path.display()
        ));
        return out;
    }

    match caption_clean {
        Some(cap) => format!(
            "{cap}\n\n[Attached Telegram {kind}: {}{detail_suffix}. Inspect the file directly to answer.]",
            saved_path.display()
        ),
        None => format!(
            "Lucky sent a Telegram {kind} without a caption: {}{detail_suffix}. Inspect it and respond appropriately.",
            saved_path.display()
        ),
    }
}

pub const MAX_UPLOAD_PHOTO_BYTES: u64 = 10 * 1024 * 1024;
pub const MAX_UPLOAD_DOC_BYTES: u64 = 50 * 1024 * 1024;

/// Validates an outbound upload path before reading any bytes.
/// Checks both the raw path (before symlink resolution) and the canonicalized
/// path (after symlink resolution) so neither `/run/secrets/*` symlinks nor
/// user symlinks pointing into secret directories can bypass the denylist.
pub fn validate_upload_path(raw: &Path, max_bytes: u64) -> Result<PathBuf> {
    if is_blocked_secret_path(raw) {
        return Err(anyhow!(
            "blocked: refusing to upload sensitive/secret file {}",
            raw.display()
        ));
    }
    let canonical = fs::canonicalize(raw)
        .with_context(|| format!("file not found or inaccessible: {}", raw.display()))?;
    if is_blocked_secret_path(&canonical) {
        return Err(anyhow!(
            "blocked: refusing to upload sensitive/secret file {}",
            canonical.display()
        ));
    }
    let meta = fs::metadata(&canonical)
        .with_context(|| format!("failed to stat {}", canonical.display()))?;
    if !meta.is_file() {
        return Err(anyhow!(
            "refusing to upload non-regular file: {}",
            canonical.display()
        ));
    }
    if meta.len() == 0 {
        return Err(anyhow!(
            "refusing to upload empty file: {}",
            canonical.display()
        ));
    }
    if meta.len() > max_bytes {
        return Err(anyhow!(
            "file {} is {} bytes (exceeds Telegram limit of {} bytes)",
            canonical.display(),
            meta.len(),
            max_bytes
        ));
    }
    Ok(canonical)
}

pub fn is_blocked_secret_path(path: &Path) -> bool {
    let blocked_abs = [
        "/run/secrets",
        "/run/secrets.d",
        "/run/secrets-rendered",
        "/run/keys",
        "/run/ghostfolio-redis",
        "/etc/shadow",
        "/etc/gshadow",
        "/etc/ssh",
        "/persist/etc/ssh",
        "/proc",
    ];
    for prefix in blocked_abs {
        if path.starts_with(prefix) {
            return true;
        }
    }

    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        let blocked_rel = [
            ".ssh",
            ".gnupg",
            ".config/gh",
            ".config/sops",
            ".config/rclone",
            ".config/opencode",
            ".local/share/keyrings",
            "sync/sops",
            ".gemini",
            ".pi",
        ];
        for rel in blocked_rel {
            if path.starts_with(home.join(rel)) {
                return true;
            }
        }
    }

    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return true;
    };
    let lower = name.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "private.yaml"
            | "secrets.yaml"
            | "keys.txt"
            | ".env"
            | "id_rsa"
            | "id_ed25519"
            | "id_ecdsa"
            | "id_dsa"
            | "auth.json"
            | "credentials.json"
            | ".netrc"
    ) {
        return true;
    }
    if lower.starts_with(".env.")
        || lower.ends_with(".sops.yaml")
        || lower.ends_with(".sops.yml")
        || lower.ends_with(".sops.json")
        || lower.ends_with(".age")
        || lower.ends_with(".pem")
        || lower.ends_with(".key")
        || lower.ends_with(".p12")
        || lower.ends_with(".pfx")
        || (lower.contains("secret") && lower.ends_with(".yaml"))
        || (lower.contains("credential") && lower.ends_with(".json"))
        || (lower.contains("token") && lower.ends_with(".json"))
    {
        return true;
    }
    false
}

fn clean_whisper_output(raw: &str) -> String {
    raw.lines()
        .map(str::trim)
        .filter(|l| {
            !l.is_empty()
                && !matches!(
                    *l,
                    "[BLANK_AUDIO]" | "(blank audio)" | "[MUSIC]" | "[SILENCE]"
                )
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn sanitize_filename(name: &str) -> String {
    let base = Path::new(name)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file.bin");
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() || cleaned.starts_with('.') {
        format!("file_{cleaned}")
    } else {
        cleaned
    }
}

fn prune_old_media(media_dir: &Path, max_keep: usize) {
    let Ok(entries) = fs::read_dir(media_dir) else {
        return;
    };
    let mut files: Vec<(u64, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if !p.is_file() {
                return None;
            }
            let mtime = e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            Some((mtime, p))
        })
        .collect();

    if files.len() <= max_keep {
        return;
    }
    files.sort_by_key(|f| std::cmp::Reverse(f.0));
    for (_, old) in files.into_iter().skip(max_keep) {
        let _ = fs::remove_file(old);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_filename_strips_paths_and_specials() {
        assert_eq!(
            sanitize_filename("../../evil file (1).pdf"),
            "evil_file__1_.pdf"
        );
        assert_eq!(sanitize_filename(".hidden"), "file_.hidden");
    }

    #[test]
    fn clean_whisper_output_filters_blank_markers() {
        let raw = "  [BLANK_AUDIO]\n  hello world \n\n  this is a test  \n";
        assert_eq!(clean_whisper_output(raw), "hello world this is a test");
    }

    #[test]
    fn build_media_prompt_handles_transcript_and_attachments() {
        let p = Path::new("/tmp/a.pdf");
        let with_cap = build_media_prompt(
            Some("summarize this"),
            "file",
            p,
            Some("application/pdf"),
            None,
            None,
        );
        assert!(with_cap.contains("summarize this"));
        assert!(with_cap.contains("/tmp/a.pdf"));

        let voice = build_media_prompt(
            None,
            "voice message",
            Path::new("/tmp/v.ogg"),
            Some("audio/ogg"),
            Some("check git status"),
            None,
        );
        assert!(voice.starts_with("check git status"));
        assert!(voice.contains("/tmp/v.ogg"));

        let sticker = build_media_prompt(
            None,
            "sticker",
            Path::new("/tmp/s.webp"),
            Some("image/webp"),
            None,
            Some("emoji: 😂, set: \"Cats\""),
        );
        assert!(sticker.contains("emoji: 😂"));
        assert!(sticker.contains("/tmp/s.webp"));
    }

    #[test]
    fn blocked_secret_path_rejects_sensitive_files_and_allows_normal_ones() {
        assert!(is_blocked_secret_path(Path::new(
            "/run/secrets/telegramBotToken"
        )));
        assert!(is_blocked_secret_path(Path::new(
            "/run/secrets.d/12/telegramBotToken"
        )));
        assert!(is_blocked_secret_path(Path::new(
            "/run/secrets/rendered/rclone.conf"
        )));
        assert!(is_blocked_secret_path(Path::new(
            "/run/secrets.d/12/rendered/rclone.conf"
        )));
        assert!(is_blocked_secret_path(Path::new(
            "/run/ghostfolio-redis/pass"
        )));
        assert!(is_blocked_secret_path(Path::new(
            "/home/rakki/Projects/NixConfig/hosts/sora/home-manager/modules/AI/shared/private.yaml"
        )));
        assert!(is_blocked_secret_path(Path::new(
            "/home/rakki/Projects/NixConfig/secrets.yaml"
        )));
        assert!(is_blocked_secret_path(Path::new("/tmp/.env.production")));
        assert!(is_blocked_secret_path(Path::new("/tmp/server.key")));
        assert!(is_blocked_secret_path(Path::new("/tmp/id_ed25519")));

        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            assert!(is_blocked_secret_path(
                &home.join(".gemini/oauth_creds.json")
            ));
            assert!(is_blocked_secret_path(&home.join(".pi/agent/auth.json")));
            assert!(is_blocked_secret_path(
                &home.join(".config/rclone/rclone.conf")
            ));
        }

        assert!(!is_blocked_secret_path(Path::new("/tmp/screenshot.png")));
        assert!(!is_blocked_secret_path(Path::new("/home/rakki/report.pdf")));
    }

    #[test]
    fn validate_upload_path_blocks_symlinks_to_secret_targets() {
        let dir = std::env::temp_dir().join(format!("tg-upload-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();

        let secret = dir.join("private.key");
        fs::write(&secret, b"super-secret").unwrap();
        let link = dir.join("innocent.txt");
        std::os::unix::fs::symlink(&secret, &link).unwrap();

        let err = validate_upload_path(&link, MAX_UPLOAD_DOC_BYTES).unwrap_err();
        assert!(err.to_string().contains("blocked:"));

        let ok_file = dir.join("report.txt");
        fs::write(&ok_file, b"hello").unwrap();
        assert!(validate_upload_path(&ok_file, MAX_UPLOAD_DOC_BYTES).is_ok());

        let _ = fs::remove_dir_all(&dir);
    }
}

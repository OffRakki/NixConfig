use anyhow::{Result, anyhow};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::time::Duration;

const API_BASE: &str = "https://api.telegram.org";
const MAX_CHUNK_CHARS: usize = 4000;

#[derive(Clone)]
pub struct TelegramClient {
    http: Client,
    token: String,
}

#[derive(Debug, Deserialize)]
struct ApiResponse<T> {
    ok: bool,
    result: Option<T>,
    description: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct Update {
    pub update_id: i64,
    pub message: Option<Message>,
    pub callback_query: Option<CallbackQuery>,
    pub message_reaction: Option<MessageReaction>,
}

#[derive(Debug, Deserialize)]
pub struct MessageReaction {
    pub chat: Chat,
    pub user: Option<User>,
    pub message_id: i64,
    pub new_reaction: Vec<Reaction>,
}

#[derive(Debug, Deserialize)]
pub struct Reaction {
    pub emoji: Option<String>,
}

#[derive(Debug)]
struct Rejected(reqwest::StatusCode);
impl std::fmt::Display for Rejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Telegram rejected sendMessage ({})", self.0)
    }
}
impl std::error::Error for Rejected {}

pub fn definitely_rejected(error: &anyhow::Error) -> bool {
    error.is::<Rejected>()
}

#[derive(Debug, Deserialize)]
pub struct CallbackQuery {
    pub id: String,
    pub from: User,
    pub message: Option<Message>,
    pub data: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct Message {
    pub message_id: i64,
    pub chat: Chat,
    pub from: Option<User>,
    pub text: Option<String>,
    pub caption: Option<String>,
    pub media_group_id: Option<String>,
    pub voice: Option<Voice>,
    pub audio: Option<Audio>,
    pub photo: Option<Vec<PhotoSize>>,
    pub document: Option<Document>,
    pub video: Option<Video>,
    pub video_note: Option<VideoNote>,
    pub reply_to_message: Option<Box<Message>>,
    pub sticker: Option<Sticker>,
}

#[derive(Debug, Deserialize)]
pub struct Sticker {
    pub file_id: String,
    #[serde(default)]
    pub is_animated: bool,
    #[serde(default)]
    pub is_video: bool,
    pub emoji: Option<String>,
    pub set_name: Option<String>,
    pub thumbnail: Option<PhotoSize>,
}

#[derive(Debug, Deserialize)]
pub struct Voice {
    pub file_id: String,
    pub mime_type: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct Audio {
    pub file_id: String,
    pub file_name: Option<String>,
    pub mime_type: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct PhotoSize {
    pub file_id: String,
    pub width: u32,
    pub height: u32,
    pub file_size: Option<u64>,
}

#[derive(Debug, Deserialize)]
pub struct Document {
    pub file_id: String,
    pub file_name: Option<String>,
    pub mime_type: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct Video {
    pub file_id: String,
    pub file_name: Option<String>,
    pub mime_type: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct VideoNote {
    pub file_id: String,
}

#[derive(Debug, Deserialize)]
pub struct TgFile {
    pub file_path: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct Chat {
    pub id: i64,
}

#[derive(Debug, Deserialize)]
pub struct User {
    pub id: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct InlineKeyboardButton {
    pub text: String,
    pub callback_data: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct InlineKeyboardMarkup {
    pub inline_keyboard: Vec<Vec<InlineKeyboardButton>>,
}

#[derive(Serialize)]
struct GetUpdatesReq {
    #[serde(skip_serializing_if = "Option::is_none")]
    offset: Option<i64>,
    timeout: u64,
    allowed_updates: [&'static str; 3],
}

#[derive(Serialize)]
struct SendMessageReq<'a> {
    chat_id: i64,
    text: &'a str,
    disable_notification: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    parse_mode: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reply_markup: Option<&'a InlineKeyboardMarkup>,
}

#[derive(Serialize)]
struct AnswerCallbackReq<'a> {
    callback_query_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<&'a str>,
}

#[derive(Serialize)]
struct SendChatActionReq<'a> {
    chat_id: i64,
    action: &'a str,
}

impl TelegramClient {
    pub fn new(token: String) -> Result<Self> {
        let http = Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(45))
            .build()?;
        Ok(Self { http, token })
    }

    fn endpoint(&self, method: &str) -> String {
        format!("{API_BASE}/bot{}/{method}", self.token)
    }

    pub async fn get_updates(&self, offset: Option<i64>, timeout_secs: u64) -> Result<Vec<Update>> {
        let req = GetUpdatesReq {
            offset,
            timeout: timeout_secs,
            allowed_updates: ["message", "callback_query", "message_reaction"],
        };
        let resp = self
            .http
            .post(self.endpoint("getUpdates"))
            .json(&req)
            .send()
            .await
            .map_err(|e| anyhow!("telegram getUpdates request failed: {}", sanitize_error(&e)))?;

        let status = resp.status();
        let body: ApiResponse<Vec<Update>> = resp
            .json()
            .await
            .map_err(|e| anyhow!("telegram getUpdates decode failed ({status}): {e}"))?;

        if !body.ok {
            return Err(anyhow!(
                "telegram getUpdates error ({status}): {}",
                body.description.unwrap_or_else(|| "unknown error".into())
            ));
        }
        Ok(body.result.unwrap_or_default())
    }

    pub async fn send_message(&self, chat_id: i64, text: &str, silent: bool) -> Result<()> {
        self.send_message_inner(chat_id, text, silent, None, false)
            .await
    }

    pub async fn send_message_returning_id(
        &self,
        chat_id: i64,
        text: &str,
        silent: bool,
    ) -> Result<i64> {
        self.post_send_message(chat_id, text, silent, None, None)
            .await?
            .ok_or_else(|| anyhow!("telegram sendMessage returned no message_id"))
    }

    pub async fn send_markdown(&self, chat_id: i64, text: &str, silent: bool) -> Result<()> {
        self.send_message_inner(chat_id, text, silent, None, true)
            .await
    }

    pub async fn send_reply_with_thinking(
        &self,
        chat_id: i64,
        thinking: Option<&str>,
        reply: &str,
        silent: bool,
    ) -> Result<()> {
        let Some(thinking_html) = thinking.and_then(crate::format::format_thinking_blockquote)
        else {
            return self.send_markdown(chat_id, reply, silent).await;
        };

        let chunks = split_message(reply, 3400);
        if let Some(first) = chunks.first() {
            let first_html = crate::format::markdown_to_telegram_html(first);
            let combined = format!("{thinking_html}\n\n{first_html}");
            if combined.chars().count() <= 4096
                && self
                    .post_send_message(chat_id, &combined, silent, Some("HTML"), None)
                    .await
                    .is_ok()
            {
                for chunk in chunks.iter().skip(1) {
                    self.send_markdown(chat_id, chunk, silent).await?;
                }
                return Ok(());
            }
        }

        // If combined exceeds 4096 chars (or fails HTML), send thinking box separately first.
        let _ = self
            .post_send_message(chat_id, &thinking_html, true, Some("HTML"), None)
            .await;
        self.send_markdown(chat_id, reply, silent).await
    }

    pub async fn send_photo(
        &self,
        chat_id: i64,
        path: &std::path::Path,
        caption: Option<&str>,
        silent: bool,
    ) -> Result<()> {
        self.send_multipart_file("sendPhoto", "photo", chat_id, path, caption, silent)
            .await
    }

    pub async fn send_document(
        &self,
        chat_id: i64,
        path: &std::path::Path,
        caption: Option<&str>,
        silent: bool,
    ) -> Result<()> {
        self.send_multipart_file("sendDocument", "document", chat_id, path, caption, silent)
            .await
    }

    async fn send_multipart_file(
        &self,
        method: &str,
        field_name: &'static str,
        chat_id: i64,
        path: &std::path::Path,
        caption: Option<&str>,
        silent: bool,
    ) -> Result<()> {
        let bytes =
            std::fs::read(path).map_err(|e| anyhow!("failed to read {}: {e}", path.display()))?;
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_string();

        let cap_clean = caption.map(str::trim).filter(|s| !s.is_empty());

        // Try HTML-formatted caption first (up to Telegram's 1024-char caption cap).
        if let Some(cap) = cap_clean {
            let html = crate::format::markdown_to_telegram_html(cap);
            if html.chars().count() <= 1024
                && self
                    .post_multipart(
                        method,
                        field_name,
                        chat_id,
                        bytes.clone(),
                        &file_name,
                        Some(&html),
                        Some("HTML"),
                        silent,
                    )
                    .await
                    .is_ok()
            {
                return Ok(());
            }
        }

        // Plain fallback (truncating caption cleanly to 1024 chars if needed).
        let plain_cap = cap_clean.map(|c| {
            if c.chars().count() <= 1024 {
                c.to_string()
            } else {
                let cut: String = c.chars().take(1023).collect();
                format!("{cut}…")
            }
        });
        self.post_multipart(
            method,
            field_name,
            chat_id,
            bytes,
            &file_name,
            plain_cap.as_deref(),
            None,
            silent,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn post_multipart(
        &self,
        method: &str,
        field_name: &'static str,
        chat_id: i64,
        bytes: Vec<u8>,
        file_name: &str,
        caption: Option<&str>,
        parse_mode: Option<&str>,
        silent: bool,
    ) -> Result<()> {
        let part = reqwest::multipart::Part::bytes(bytes).file_name(file_name.to_string());
        let mut form = reqwest::multipart::Form::new()
            .text("chat_id", chat_id.to_string())
            .text("disable_notification", silent.to_string())
            .part(field_name, part);
        if let Some(cap) = caption {
            form = form.text("caption", cap.to_string());
        }
        if let Some(pm) = parse_mode {
            form = form.text("parse_mode", pm.to_string());
        }

        let resp = self
            .http
            .post(self.endpoint(method))
            .timeout(Duration::from_secs(120))
            .multipart(form)
            .send()
            .await
            .map_err(|e| anyhow!("telegram {method} request failed: {}", sanitize_error(&e)))?;

        let status = resp.status();
        let body: ApiResponse<serde_json::Value> = resp
            .json()
            .await
            .map_err(|e| anyhow!("telegram {method} decode failed ({status}): {e}"))?;

        if !body.ok {
            return Err(anyhow!(
                "telegram {method} error ({status}): {}",
                body.description.unwrap_or_else(|| "unknown error".into())
            ));
        }
        Ok(())
    }

    pub async fn send_message_with_keyboard(
        &self,
        chat_id: i64,
        text: &str,
        keyboard: &InlineKeyboardMarkup,
    ) -> Result<()> {
        self.send_message_inner(chat_id, text, false, Some(keyboard), false)
            .await
    }

    pub async fn set_reaction(
        &self,
        chat_id: i64,
        message_id: i64,
        emoji: Option<&str>,
    ) -> Result<()> {
        let reaction: Vec<_> = emoji
            .into_iter()
            .map(|emoji| {
                serde_json::json!({
                    "type": "emoji", "emoji": emoji
                })
            })
            .collect();
        let response = self.http.post(self.endpoint("setMessageReaction"))
            .timeout(Duration::from_secs(3))
            .json(&serde_json::json!({"chat_id": chat_id, "message_id": message_id, "reaction": reaction}))
            .send().await.map_err(|e| anyhow!("{}", sanitize_error(&e)))?;
        let body: ApiResponse<bool> = response
            .json()
            .await
            .map_err(|e| anyhow!("{}", sanitize_error(&e)))?;
        if !body.ok {
            return Err(anyhow!("Telegram rejected reaction"));
        }
        Ok(())
    }

    pub async fn send_dot(
        &self,
        chat_id: i64,
        text: &str,
        silent: bool,
        keyboard: &InlineKeyboardMarkup,
        markdown: bool,
    ) -> Result<i64> {
        let mut sent = None;
        if markdown {
            let html = crate::format::markdown_to_telegram_html(text);
            if html.len() <= 4096 {
                match self
                    .post_send_message(chat_id, &html, silent, Some("HTML"), Some(keyboard))
                    .await
                {
                    Ok(id) => sent = Some(id),
                    Err(e)
                        if e.downcast_ref::<Rejected>()
                            .is_some_and(|r| r.0.as_u16() == 400) => {}
                    Err(e) => return Err(e),
                }
            }
        }
        let id = match sent {
            Some(id) => id,
            None => {
                self.post_send_message(chat_id, text, silent, None, Some(keyboard))
                    .await?
            }
        };
        id.ok_or_else(|| anyhow!("Telegram accepted sendMessage without message ID"))
    }

    async fn send_message_inner(
        &self,
        chat_id: i64,
        text: &str,
        silent: bool,
        keyboard: Option<&InlineKeyboardMarkup>,
        as_markdown: bool,
    ) -> Result<()> {
        let max_len = if as_markdown { 3400 } else { MAX_CHUNK_CHARS };
        let chunks = split_message(text, max_len);
        let last_idx = chunks.len().saturating_sub(1);
        for (idx, chunk) in chunks.into_iter().enumerate() {
            let markup = if idx == last_idx { keyboard } else { None };
            if as_markdown {
                let html = crate::format::markdown_to_telegram_html(&chunk);
                if html.chars().count() <= 4096 {
                    match self
                        .post_send_message(chat_id, &html, silent, Some("HTML"), markup)
                        .await
                    {
                        Ok(_) => continue,
                        Err(e)
                            if e.downcast_ref::<Rejected>()
                                .is_some_and(|r| r.0.as_u16() == 400) => {}
                        Err(e) => return Err(e),
                    }
                }
            }
            self.post_send_message(chat_id, &chunk, silent, None, markup)
                .await?;
        }
        Ok(())
    }

    async fn post_send_message(
        &self,
        chat_id: i64,
        text: &str,
        silent: bool,
        parse_mode: Option<&str>,
        keyboard: Option<&InlineKeyboardMarkup>,
    ) -> Result<Option<i64>> {
        let req = SendMessageReq {
            chat_id,
            text,
            disable_notification: silent,
            parse_mode,
            reply_markup: keyboard,
        };
        let resp = self
            .http
            .post(self.endpoint("sendMessage"))
            .json(&req)
            .send()
            .await
            .map_err(|e| {
                anyhow!(
                    "telegram sendMessage request failed: {}",
                    sanitize_error(&e)
                )
            })?;

        let status = resp.status();
        let body: ApiResponse<serde_json::Value> = resp.json().await.map_err(|e| {
            anyhow!(
                "telegram sendMessage decode failed ({status}): {}",
                sanitize_error(&e)
            )
        })?;

        if !body.ok {
            if status.is_client_error() {
                return Err(Rejected(status).into());
            }
            return Err(anyhow!(
                "telegram sendMessage failed ({status}); delivery unknown"
            ));
        }
        let msg_id = body
            .result
            .as_ref()
            .and_then(|v| v.get("message_id"))
            .and_then(|v| v.as_i64());
        Ok(msg_id)
    }

    pub async fn answer_callback_query(
        &self,
        callback_query_id: &str,
        text: Option<&str>,
    ) -> Result<()> {
        let req = AnswerCallbackReq {
            callback_query_id,
            text,
        };
        let _ = self
            .http
            .post(self.endpoint("answerCallbackQuery"))
            .json(&req)
            .send()
            .await
            .map_err(|e| {
                anyhow!(
                    "telegram answerCallbackQuery failed: {}",
                    sanitize_error(&e)
                )
            })?;
        Ok(())
    }

    pub async fn edit_message_text(
        &self,
        chat_id: i64,
        message_id: i64,
        text: &str,
        keyboard: &InlineKeyboardMarkup,
    ) -> Result<()> {
        #[derive(Serialize)]
        struct EditMessageReq<'a> {
            chat_id: i64,
            message_id: i64,
            text: &'a str,
            reply_markup: &'a InlineKeyboardMarkup,
        }
        let req = EditMessageReq {
            chat_id,
            message_id,
            text,
            reply_markup: keyboard,
        };
        let resp = self
            .http
            .post(self.endpoint("editMessageText"))
            .json(&req)
            .send()
            .await
            .map_err(|e| {
                anyhow!(
                    "telegram editMessageText request failed: {}",
                    sanitize_error(&e)
                )
            })?;

        let status = resp.status();
        let body: ApiResponse<serde_json::Value> = resp
            .json()
            .await
            .map_err(|e| anyhow!("telegram editMessageText decode failed ({status}): {e}"))?;

        if !body.ok {
            let desc = body.description.unwrap_or_else(|| "unknown error".into());
            // Re-tapping the currently active tab returns "message is not modified"; ignore it.
            if desc.contains("message is not modified") {
                return Ok(());
            }
            return Err(anyhow!("telegram editMessageText error ({status}): {desc}"));
        }
        Ok(())
    }

    pub async fn send_typing(&self, chat_id: i64) -> Result<()> {
        let req = SendChatActionReq {
            chat_id,
            action: "typing",
        };
        let _ = self
            .http
            .post(self.endpoint("sendChatAction"))
            .json(&req)
            .send()
            .await
            .map_err(|e| anyhow!("telegram sendChatAction failed: {}", sanitize_error(&e)))?;
        Ok(())
    }

    pub async fn set_my_commands(&self, commands: &[(&str, &str)]) -> Result<()> {
        #[derive(Serialize)]
        struct BotCommand<'a> {
            command: &'a str,
            description: &'a str,
        }
        #[derive(Serialize)]
        struct SetMyCommandsReq<'a> {
            commands: Vec<BotCommand<'a>>,
        }
        let req = SetMyCommandsReq {
            commands: commands
                .iter()
                .map(|(command, description)| BotCommand {
                    command,
                    description,
                })
                .collect(),
        };
        let resp = self
            .http
            .post(self.endpoint("setMyCommands"))
            .json(&req)
            .send()
            .await
            .map_err(|e| anyhow!("telegram setMyCommands failed: {}", sanitize_error(&e)))?;
        if !resp.status().is_success() {
            return Err(anyhow!("telegram setMyCommands HTTP {}", resp.status()));
        }
        Ok(())
    }

    pub async fn edit_plain_message_text(
        &self,
        chat_id: i64,
        message_id: i64,
        text: &str,
    ) -> Result<()> {
        #[derive(Serialize)]
        struct EditPlainReq<'a> {
            chat_id: i64,
            message_id: i64,
            text: &'a str,
        }
        let resp = self
            .http
            .post(self.endpoint("editMessageText"))
            .json(&EditPlainReq {
                chat_id,
                message_id,
                text,
            })
            .send()
            .await
            .map_err(|e| {
                anyhow!(
                    "telegram editMessageText request failed: {}",
                    sanitize_error(&e)
                )
            })?;
        let status = resp.status();
        let body: ApiResponse<serde_json::Value> = resp
            .json()
            .await
            .map_err(|e| anyhow!("telegram editMessageText decode failed ({status}): {e}"))?;
        if !body.ok {
            let desc = body.description.unwrap_or_else(|| "unknown error".into());
            if desc.contains("message is not modified") {
                return Ok(());
            }
            return Err(anyhow!("telegram editMessageText error ({status}): {desc}"));
        }
        Ok(())
    }

    pub async fn pin_chat_message(
        &self,
        chat_id: i64,
        message_id: i64,
        silent: bool,
    ) -> Result<()> {
        #[derive(Serialize)]
        struct PinReq {
            chat_id: i64,
            message_id: i64,
            disable_notification: bool,
        }
        let resp = self
            .http
            .post(self.endpoint("pinChatMessage"))
            .json(&PinReq {
                chat_id,
                message_id,
                disable_notification: silent,
            })
            .send()
            .await
            .map_err(|e| {
                anyhow!(
                    "telegram pinChatMessage request failed: {}",
                    sanitize_error(&e)
                )
            })?;
        let status = resp.status();
        let body: ApiResponse<bool> = resp
            .json()
            .await
            .map_err(|e| anyhow!("telegram pinChatMessage decode failed ({status}): {e}"))?;
        if !body.ok {
            return Err(anyhow!(
                "telegram pinChatMessage error ({status}): {}",
                body.description.unwrap_or_else(|| "unknown error".into())
            ));
        }
        Ok(())
    }

    pub async fn get_file(&self, file_id: &str) -> Result<TgFile> {
        #[derive(Serialize)]
        struct GetFileReq<'a> {
            file_id: &'a str,
        }
        let resp = self
            .http
            .post(self.endpoint("getFile"))
            .json(&GetFileReq { file_id })
            .send()
            .await
            .map_err(|e| anyhow!("telegram getFile request failed: {}", sanitize_error(&e)))?;

        let status = resp.status();
        let body: ApiResponse<TgFile> = resp
            .json()
            .await
            .map_err(|e| anyhow!("telegram getFile decode failed ({status}): {e}"))?;

        if !body.ok {
            return Err(anyhow!(
                "telegram getFile error ({status}): {}",
                body.description.unwrap_or_else(|| "unknown error".into())
            ));
        }
        body.result
            .ok_or_else(|| anyhow!("telegram getFile returned empty result"))
    }

    pub async fn download_file(&self, file_path: &str, dest: &std::path::Path) -> Result<()> {
        let url = format!("{API_BASE}/file/bot{}/{file_path}", self.token);
        let resp = self
            .http
            .get(&url)
            .timeout(Duration::from_secs(120))
            .send()
            .await
            .map_err(|e| anyhow!("telegram file download failed: {}", sanitize_error(&e)))?;

        if !resp.status().is_success() {
            return Err(anyhow!(
                "telegram file download returned HTTP {}",
                resp.status()
            ));
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| anyhow!("telegram file read failed: {}", sanitize_error(&e)))?;

        let tmp = dest.with_extension("part");
        std::fs::write(&tmp, &bytes)?;
        std::fs::rename(&tmp, dest)?;
        Ok(())
    }
}

/// Strip URLs from reqwest errors so the bot token is never leaked to logs.
fn sanitize_error(err: &reqwest::Error) -> String {
    let mut parts = Vec::new();
    if err.is_timeout() {
        parts.push("timeout");
    }
    if err.is_connect() {
        parts.push("connect");
    }
    if err.is_request() {
        parts.push("request");
    }
    if err.is_body() {
        parts.push("body");
    }
    if err.is_decode() {
        parts.push("decode");
    }
    if let Some(status) = err.status() {
        return format!("HTTP {status} ({})", parts.join(", "));
    }
    if parts.is_empty() {
        "network error".into()
    } else {
        parts.join(", ")
    }
}

pub fn split_message(text: &str, max_chars: usize) -> Vec<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return vec!["(empty response)".into()];
    }
    if trimmed.chars().count() <= max_chars {
        return vec![trimmed.to_string()];
    }

    let mut chunks = Vec::new();
    let mut remaining = trimmed;

    while !remaining.is_empty() {
        if remaining.chars().count() <= max_chars {
            chunks.push(remaining.to_string());
            break;
        }

        let cutoff_byte = remaining
            .char_indices()
            .nth(max_chars)
            .map(|(idx, _)| idx)
            .unwrap_or(remaining.len());

        let window = &remaining[..cutoff_byte];
        let split_at = window
            .rfind('\n')
            .filter(|&pos| pos > cutoff_byte / 2)
            .or_else(|| window.rfind(' ').filter(|&pos| pos > cutoff_byte / 2))
            .unwrap_or(cutoff_byte);

        let piece = remaining[..split_at].trim_end();
        if !piece.is_empty() {
            chunks.push(piece.to_string());
        }
        remaining = remaining[split_at..].trim_start();
    }

    if chunks.is_empty() {
        vec!["(empty response)".into()]
    } else {
        chunks
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_message_handles_empty_and_short() {
        assert_eq!(split_message("   ", 10), vec!["(empty response)"]);
        assert_eq!(split_message("hello", 10), vec!["hello"]);
    }

    #[test]
    fn split_message_prefers_newlines_and_respects_unicode() {
        let text = "line one\nline two\nline three";
        let chunks = split_message(text, 18);
        assert_eq!(chunks, vec!["line one\nline two", "line three"]);

        let unicode = "é".repeat(25);
        let chunks = split_message(&unicode, 10);
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0].chars().count(), 10);
        assert_eq!(chunks[1].chars().count(), 10);
        assert_eq!(chunks[2].chars().count(), 5);
    }
}

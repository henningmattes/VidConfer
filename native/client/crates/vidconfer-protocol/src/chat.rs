//! Port of `packages/protocol/chat.ts`.
//!
//! Chat messages travel only over the authenticated, DTLS-encrypted `vidconfer-control`
//! data channels. The sender's name and role are never taken from the message: receivers
//! use the host-signed admission of the channel's peer.

use std::collections::HashMap;

use serde::Serialize;
use serde_json::Value;

use crate::js::{is_uuid, js_trim, safe_integer, utf16_len};
use crate::{ChatMode, Role};

pub const MAX_CHAT_TEXT: usize = 2000;
/// A sender allows itself 8 messages in any 10 seconds. Receivers allow twice as many,
/// because delivery delays vary.
pub const CHAT_SEND_RATE: (usize, i64) = (8, 10_000);
pub const CHAT_RECEIVE_RATE: (usize, i64) = (16, 10_000);
pub const CHAT_HISTORY: usize = 500;

/// `ChatPayload`: exactly these four fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatPayload {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub id: String,
    pub sent_at: i64,
    pub text: String,
}

impl ChatPayload {
    pub fn new(id: String, sent_at: i64, text: String) -> Self {
        ChatPayload { kind: "chat", id, sent_at, text }
    }
}

/// Control characters except tab and line break, and bidirectional overrides that could
/// make a message look as if it came from somebody else.
fn removed(c: char) -> bool {
    matches!(
        c,
        '\u{0000}'..='\u{0008}'
            | '\u{000b}'..='\u{001f}'
            | '\u{007f}'..='\u{009f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}'
    )
}

/// `cleanChatText(value)`: at most 2000 UTF-16 units before cleaning, line breaks
/// normalized, control and bidi characters removed, trimmed; `None` if nothing is left.
pub fn clean_chat_text(value: &str) -> Option<String> {
    if utf16_len(value) > MAX_CHAT_TEXT {
        return None;
    }
    let normalized = value.replace("\r\n", "\n").replace('\r', "\n");
    let stripped: String = normalized.chars().filter(|c| !removed(*c)).collect();
    let text = js_trim(&stripped);
    (!text.is_empty()).then(|| text.to_owned())
}

/// `parseChatPayload(value)`: strict shape, a message that claims a sender, name or role is
/// a forgery and is dropped.
pub fn parse_chat_payload(value: &Value) -> Option<ChatPayload> {
    let m = value.as_object()?;
    let mut keys: Vec<&str> = m.keys().map(String::as_str).collect();
    keys.sort_unstable();
    if keys != ["id", "sentAt", "text", "type"] || m.get("type")?.as_str()? != "chat" {
        return None;
    }
    let id = m.get("id")?.as_str().filter(|id| is_uuid(id))?;
    let sent_at = safe_integer(m.get("sentAt")).filter(|t| *t > 0)?;
    let text = clean_chat_text(m.get("text")?.as_str()?)?;
    Some(ChatPayload::new(id.to_owned(), sent_at, text))
}

/// `mayChat(mode, role)`.
pub fn may_chat(mode: ChatMode, role: Role) -> bool {
    mode == ChatMode::All || (mode == ChatMode::Host && role == Role::Host)
}

/// Sliding-window limit per key, for example per sending participant (`RateLimit`).
#[derive(Debug, Clone)]
pub struct RateLimit {
    limit: usize,
    window_ms: i64,
    hits: HashMap<String, Vec<i64>>,
}

impl RateLimit {
    pub fn new(limit: usize, window_ms: i64) -> Self {
        RateLimit { limit, window_ms, hits: HashMap::new() }
    }
    pub fn allow(&mut self, key: &str, now: i64) -> bool {
        let window = self.window_ms;
        let recent = self.hits.entry(key.to_owned()).or_default();
        recent.retain(|t| now - t < window);
        if recent.len() >= self.limit {
            return false;
        }
        recent.push(now);
        true
    }
    pub fn clear(&mut self) {
        self.hits.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ID: &str = "0b8f8a3e-6a43-4c4f-9a35-2f0d1c6b7e11";

    #[test]
    fn text_is_cleaned_like_typescript() {
        assert_eq!(clean_chat_text("  Hallo\r\nWelt \u{202e}\u{0007}\t "), Some("Hallo\nWelt".into()));
        assert_eq!(clean_chat_text("a\rb"), Some("a\nb".into()));
        assert_eq!(clean_chat_text(" \u{2066}\u{0000} "), None);
        assert_eq!(clean_chat_text(&"x".repeat(2000)).map(|t| t.len()), Some(2000));
        assert_eq!(clean_chat_text(&"x".repeat(2001)), None);
        // 1000 emoji are 2000 UTF-16 units, one more is too long.
        assert!(clean_chat_text(&"😀".repeat(1000)).is_some());
        assert!(clean_chat_text(&"😀".repeat(1001)).is_none());
        // Tab inside the text stays.
        assert_eq!(clean_chat_text("a\tb"), Some("a\tb".into()));
    }

    #[test]
    fn payload_shape_is_strict() {
        let ok = json!({ "type": "chat", "id": ID, "sentAt": 1_700_000_000_000i64, "text": " hi " });
        assert_eq!(parse_chat_payload(&ok).unwrap().text, "hi");
        let mut forged = ok.clone();
        forged["name"] = "Gastgeber".into();
        assert!(parse_chat_payload(&forged).is_none());
        let mut forged = ok.clone();
        forged["from"] = ID.into();
        assert!(parse_chat_payload(&forged).is_none());
        for (field, value) in [
            ("id", json!("not-a-uuid")),
            ("sentAt", json!(0)),
            ("sentAt", json!(1.5)),
            ("sentAt", json!("1")),
            ("text", json!(5)),
            ("text", json!("   ")),
            ("type", json!("chat-delete")),
        ] {
            let mut bad = ok.clone();
            bad[field] = value;
            assert!(parse_chat_payload(&bad).is_none(), "{field}");
        }
        assert!(parse_chat_payload(&json!(["chat"])).is_none());
    }

    #[test]
    fn chat_mode_and_rate_limit() {
        assert!(may_chat(ChatMode::All, Role::Guest));
        assert!(!may_chat(ChatMode::Host, Role::Guest));
        assert!(may_chat(ChatMode::Host, Role::Host));
        assert!(!may_chat(ChatMode::Off, Role::Host));
        let mut limit = RateLimit::new(8, 10_000);
        for i in 0..8 {
            assert!(limit.allow("a", 1000 + i));
        }
        assert!(!limit.allow("a", 1100));
        assert!(limit.allow("b", 1100));
        assert!(limit.allow("a", 11_000));
    }
}

//! Invitation links: parsing, the relay addresses derived from them and the room check
//! (`GET /api/rooms/<id>`) the browser does before showing the preview.

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use vidconfer_protocol::{self as proto, Invite};

use crate::view::RoomInfo;

/// A parsed guest invitation. The secrets live only in `invite` and are never logged.
#[derive(Clone)]
pub struct Link {
    pub invite: Invite,
    /// `https://host[:port]`, sent as `Origin` like the browser does.
    pub origin: String,
    /// `wss://host[:port]/api/rooms/<id>/socket`
    pub socket_url: String,
}

impl std::fmt::Debug for Link {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Link").field("origin", &self.origin).field("room", &self.invite.room_id).finish()
    }
}

pub const LINK_INVALID: &str = "Bitte einen vollständigen VidConfer-Einladungslink verwenden.";
pub const HTTPS_REQUIRED: &str = "VidConfer benötigt HTTPS. Für lokale Tests ist localhost geeignet.";
pub const HOST_LINK: &str = "Das ist ein persönlicher Gastgeberlink. Die Windows-App tritt in diesem Stand als Gast bei; bitte den Teilnehmerlink verwenden und den Gastgeberlink im Browser öffnen.";

/// The room uses the server mode (SFU with SFrame), which this client does not speak yet.
pub const SFU_UNSUPPORTED: &str = "Diese Konferenz nutzt den Servermodus. VidConfer für Windows unterstützt bisher nur direkte Verbindungen; bitte im Browser teilnehmen.";

fn is_local(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "[::1]" | "::1") || host.ends_with(".localhost")
}

/// Parses a guest link (`https://…/room/<id>#k=…&a=…&p=…`).
pub fn parse_link(text: &str) -> Result<Link, String> {
    let text = text.trim();
    let url = url::Url::parse(text).map_err(|_| LINK_INVALID.to_owned())?;
    let secure = match url.scheme() {
        "https" => true,
        "http" => false,
        _ => return Err(LINK_INVALID.into()),
    };
    let host = url.host_str().ok_or(LINK_INVALID)?.to_owned();
    if !secure && !is_local(&host) {
        return Err(HTTPS_REQUIRED.into());
    }
    let invite = proto::parse_invite(url.as_str()).map_err(|e| e.to_string())?;
    if invite.host_private.is_some() {
        return Err(HOST_LINK.into());
    }
    let authority = match url.port() {
        Some(port) => format!("{}:{port}", url.host_str().unwrap_or_default()),
        None => url.host_str().unwrap_or_default().to_owned(),
    };
    let origin = format!("{}://{authority}", url.scheme());
    let socket_url =
        format!("{}://{authority}/api/rooms/{}/socket", if secure { "wss" } else { "ws" }, invite.room_id);
    Ok(Link { invite, origin, socket_url })
}

/// Server texts are shown as plain text: no control characters, bounded length.
pub fn clean_message(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(300).collect()
}

fn agent() -> Result<ureq::Agent, String> {
    let tls = native_tls::TlsConnector::new().map_err(|e| e.to_string())?;
    Ok(ureq::AgentBuilder::new()
        .tls_connector(Arc::new(tls))
        .timeout(Duration::from_secs(15))
        .redirects(0)
        .build())
}

/// `loadRoom()`: checks the access token with the relay and returns title, expiry and
/// whether a password is needed. Blocking; call it off the UI thread.
pub fn fetch_room(link: &Link) -> Result<RoomInfo, String> {
    let url = format!("{}/api/rooms/{}", link.origin, link.invite.room_id);
    let response = agent()?
        .get(&url)
        .set("X-Room-Access", &link.invite.access_token)
        .set("Accept", "application/json")
        .call();
    let body: Value = match response {
        Ok(r) => r.into_json().map_err(|_| "Die Antwort des Servers ist ungültig.".to_owned())?,
        Err(ureq::Error::Status(_, r)) => {
            let body: Value = r.into_json().unwrap_or(Value::Null);
            return Err(body["error"]
                .as_str()
                .map(clean_message)
                .unwrap_or_else(|| "Die Anfrage ist fehlgeschlagen.".into()));
        }
        Err(_) => return Err("Der VidConfer-Server ist nicht erreichbar. Bitte Adresse und Internetverbindung prüfen.".into()),
    };
    let id = body["id"].as_str().unwrap_or_default();
    if id != link.invite.room_id {
        return Err("Die Antwort des Servers passt nicht zu dieser Einladung.".into());
    }
    // Only a hint before joining; the host-signed state in the admission decides (session.rs).
    if body["media"].as_str() == Some("sfu") {
        return Err(SFU_UNSUPPORTED.into());
    }
    Ok(RoomInfo {
        id: id.to_owned(),
        title: proto::clean_name(body["title"].as_str().unwrap_or_default(), "Konferenz"),
        expires_at: body["expiresAt"].as_i64().unwrap_or(0),
        password_required: body["passwordRequired"].as_bool().unwrap_or(false),
        locked: body["locked"].as_bool().unwrap_or(false),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(origin: &str, host: bool) -> String {
        let (public, private) = proto::create_host_keys();
        let invite = Invite {
            room_id: uuid::Uuid::new_v4().to_string(),
            secret: proto::random_secret(),
            access_token: proto::random_secret(),
            host_public: public,
            host_token: host.then(proto::random_secret),
            host_private: host.then_some(private),
        };
        proto::invite_url(&invite, origin, host).unwrap()
    }

    #[test]
    fn guest_links_give_origin_and_socket() {
        let l = parse_link(&format!("  {}  ", link("https://vc.example.org", false))).unwrap();
        assert_eq!(l.origin, "https://vc.example.org");
        assert!(l.socket_url.starts_with("wss://vc.example.org/api/rooms/"));
        assert!(l.socket_url.ends_with("/socket"));
        let l = parse_link(&link("http://localhost:4411", false)).unwrap();
        assert_eq!(l.origin, "http://localhost:4411");
        assert!(l.socket_url.starts_with("ws://localhost:4411/api/rooms/"));
        assert!(format!("{l:?}").contains("localhost") && !format!("{l:?}").contains(&l.invite.secret));
    }

    #[test]
    fn host_links_plain_http_and_garbage_are_refused() {
        assert_eq!(parse_link(&link("https://vc.example.org", true)).unwrap_err(), HOST_LINK);
        assert_eq!(parse_link(&link("http://vc.example.org", false)).unwrap_err(), HTTPS_REQUIRED);
        assert!(parse_link("vc.example.org/room/x").is_err());
        assert!(parse_link("ftp://vc.example.org/room/x#k=1").is_err());
        let truncated = link("https://vc.example.org", false);
        assert!(parse_link(&truncated[..truncated.len() - 20]).is_err());
    }
}

//! Invitation links: parsing, the relay addresses derived from them and the room check
//! (`GET /api/rooms/<id>`) the browser does before showing the preview, and creating a room
//! (`POST /api/rooms`) for a host.

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use vidconfer_protocol::{self as proto, Invite};

use crate::session::{HostStart, resolve_host_state};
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
pub const HOST_LINK_INCOMPLETE: &str = "Dieser Gastgeberlink ist unvollständig. Bitte den vollständigen Gastgeberlink verwenden.";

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
    // A host link carries the host key and the host token; one without the other is useless.
    if invite.host_private.is_some() != invite.host_token.is_some() {
        return Err(HOST_LINK_INCOMPLETE.into());
    }
    let origin = origin_of(&url);
    Ok(link_for(invite, &origin))
}

fn origin_of(url: &url::Url) -> String {
    let authority = match url.port() {
        Some(port) => format!("{}:{port}", url.host_str().unwrap_or_default()),
        None => url.host_str().unwrap_or_default().to_owned(),
    };
    format!("{}://{authority}", url.scheme())
}

fn link_for(invite: Invite, origin: &str) -> Link {
    let ws = origin.replacen("https://", "wss://", 1).replacen("http://", "ws://", 1);
    let socket_url = format!("{ws}/api/rooms/{}/socket", invite.room_id);
    Link { invite, origin: origin.to_owned(), socket_url }
}

impl Link {
    /// Joined with a host link: this device acts as the host.
    pub fn is_host(&self) -> bool {
        self.invite.host_private.is_some() && self.invite.host_token.is_some()
    }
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

const UNREACHABLE: &str = "Der VidConfer-Server ist nicht erreichbar. Bitte Adresse und Internetverbindung prüfen.";

/// The JSON answer of the relay, or its German error text.
fn answer(response: Result<ureq::Response, ureq::Error>, unauthorized: &str) -> Result<Value, String> {
    match response {
        Ok(r) => r.into_json().map_err(|_| "Die Antwort des Servers ist ungültig.".to_owned()),
        Err(ureq::Error::Status(status, r)) => {
            // A reverse proxy may answer with HTML, for example when a login is required.
            let body: Value = r.into_json().unwrap_or(Value::Null);
            Err(body["error"].as_str().map(clean_message).unwrap_or_else(|| {
                if status == 401 { unauthorized.to_owned() } else { "Die Anfrage ist fehlgeschlagen.".to_owned() }
            }))
        }
        Err(_) => Err(UNREACHABLE.into()),
    }
}

fn room_info(body: &Value) -> RoomInfo {
    RoomInfo {
        id: body["id"].as_str().unwrap_or_default().to_owned(),
        title: proto::clean_name(body["title"].as_str().unwrap_or_default(), "Konferenz"),
        expires_at: body["expiresAt"].as_i64().unwrap_or(0),
        password_required: body["passwordRequired"].as_bool().unwrap_or(false),
        locked: body["locked"].as_bool().unwrap_or(false),
    }
}

/// `loadRoom()`: checks the access token with the relay and returns title, expiry and
/// whether a password is needed; for a host link also the room state to start from.
/// Blocking; call it off the UI thread.
pub fn fetch_room(link: &Link) -> Result<(RoomInfo, Option<HostStart>), String> {
    let url = format!("{}/api/rooms/{}", link.origin, link.invite.room_id);
    let mut request = agent()?.get(&url).set("X-Room-Access", &link.invite.access_token).set("Accept", "application/json");
    if let (true, Some(token)) = (link.is_host(), &link.invite.host_token) {
        request = request.set("X-Host-Access", token);
    }
    let body = answer(request.call(), "Die Anfrage ist fehlgeschlagen.")?;
    let id = body["id"].as_str().unwrap_or_default();
    if id != link.invite.room_id {
        return Err("Die Antwort des Servers passt nicht zu dieser Einladung.".into());
    }
    // Only a hint before joining; the host-signed state in the admission decides (session.rs).
    if body["media"].as_str() == Some("sfu") {
        return Err(SFU_UNSUPPORTED.into());
    }
    let host = if link.is_host() { Some(resolve_host_state(&body, &link.invite)?) } else { None };
    Ok((room_info(&body), host))
}

/// What a host enters to create a room (the web app's "Deine Konferenz starten").
#[derive(Clone, Default)]
pub struct NewRoom {
    /// Address of the VidConfer server, e.g. `https://video.example.org`.
    pub server: String,
    /// Login for the reverse proxy (HTTP Basic Auth in front of `/api/rooms`), if required.
    pub user: String,
    pub login_password: String,
    pub title: String,
    /// Conference password (optional).
    pub password: String,
    pub duration_minutes: u32,
    pub waiting_room: bool,
}

impl std::fmt::Debug for NewRoom {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NewRoom").field("server", &self.server).field("title", &self.title).finish_non_exhaustive()
    }
}

/// Standard base64 with padding, for the Basic Auth header.
fn base64(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

pub const LOGIN_REQUIRED: &str =
    "Der Server verlangt zum Anlegen eines Raums eine Anmeldung. Bitte Benutzername und Passwort eingeben.";
pub const LOGIN_REFUSED: &str = "Die Anmeldung wurde abgewiesen. Bitte Benutzername und Passwort prüfen.";

/// The server origin from what the host typed (`video.example.org`, a full URL or a link).
pub fn server_origin(text: &str) -> Result<String, String> {
    let text = text.trim();
    let with_scheme = if text.contains("://") { text.to_owned() } else { format!("https://{text}") };
    let url = url::Url::parse(&with_scheme).map_err(|_| "Bitte die Adresse des VidConfer-Servers eingeben.".to_owned())?;
    let host = url.host_str().ok_or("Bitte die Adresse des VidConfer-Servers eingeben.")?;
    match url.scheme() {
        "https" => {}
        "http" if is_local(host) => {}
        "http" => return Err(HTTPS_REQUIRED.into()),
        _ => return Err("Bitte die Adresse des VidConfer-Servers eingeben.".into()),
    }
    Ok(origin_of(&url))
}

/// `create()` / `prepareRoom()`: new host keys and room id, a host-signed initial state with
/// the waiting-room choice (P2P: no media field), `POST /api/rooms`. Returns the host link,
/// the room and the state to start from. Blocking; call it off the UI thread.
pub fn create_room(new: &NewRoom) -> Result<(Link, RoomInfo, HostStart), String> {
    let origin = server_origin(&new.server)?;
    let (host_public, host_private) = proto::create_host_keys();
    let mut invite = Invite {
        room_id: uuid::Uuid::new_v4().to_string(),
        secret: proto::random_secret(),
        access_token: String::new(),
        host_public: host_public.clone(),
        host_token: None,
        host_private: Some(host_private),
    };
    let state = proto::RoomState {
        waiting_room: Some(new.waiting_room),
        chat: Some(proto::ChatMode::All),
        whiteboard: Some(proto::WhiteboardMode::All),
        ..Default::default()
    };
    let state_token = proto::sign_room_state(&invite, &state).map_err(|e| e.to_string())?;
    let duration = new.duration_minutes.clamp(15, 1440);
    let body = serde_json::json!({
        "title": proto::clean_name(&new.title, "Unsere Konferenz"),
        "password": new.password,
        "durationMinutes": duration,
        "hostPublic": host_public,
        "roomId": invite.room_id,
        "state": state_token,
    });
    // The server accepts room creation only from its own origin, like a browser form.
    let mut request =
        agent()?.post(&format!("{origin}/api/rooms")).set("Accept", "application/json").set("Origin", &origin);
    if !new.user.is_empty() || !new.login_password.is_empty() {
        let basic = base64(format!("{}:{}", new.user, new.login_password).as_bytes());
        request = request.set("Authorization", &format!("Basic {basic}"));
    }
    let unauthorized = if new.user.is_empty() { LOGIN_REQUIRED } else { LOGIN_REFUSED };
    let result = answer(request.send_json(body), unauthorized)?;
    let room = room_info(&result["room"]);
    let (Some(access), Some(host_token)) = (result["accessToken"].as_str(), result["hostToken"].as_str()) else {
        return Err("Der Raum konnte nicht angelegt werden.".into());
    };
    if room.id != invite.room_id || !proto::js::is_token(access) || !proto::js::is_token(host_token) {
        return Err("Der Raum konnte nicht angelegt werden.".into());
    }
    invite.access_token = access.to_owned();
    invite.host_token = Some(host_token.to_owned());
    let room = RoomInfo {
        expires_at: room.expires_at.min(proto::now_ms() + duration as i64 * 60_000),
        password_required: !new.password.is_empty(),
        ..room
    };
    Ok((link_for(invite, &origin), room, HostStart { state, verified: true }))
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
    fn host_links_open_as_host() {
        let l = parse_link(&link("https://vc.example.org", true)).unwrap();
        assert!(l.is_host());
        assert!(l.socket_url.starts_with("wss://vc.example.org/api/rooms/"));
        assert!(!parse_link(&link("https://vc.example.org", false)).unwrap().is_host());
    }

    #[test]
    fn basic_auth_is_standard_base64() {
        assert_eq!(base64(b"Aladdin:open sesame"), "QWxhZGRpbjpvcGVuIHNlc2FtZQ==");
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(base64(b""), "");
    }

    #[test]
    fn server_addresses_become_origins() {
        assert_eq!(server_origin("video.example.org").unwrap(), "https://video.example.org");
        assert_eq!(server_origin(" https://video.example.org/room/x#k=1 ").unwrap(), "https://video.example.org");
        assert_eq!(server_origin("http://localhost:4861").unwrap(), "http://localhost:4861");
        assert_eq!(server_origin("http://video.example.org").unwrap_err(), HTTPS_REQUIRED);
        assert!(server_origin("ftp://video.example.org").is_err());
        assert!(server_origin("").is_err());
    }

    #[test]
    fn plain_http_and_garbage_are_refused() {
        assert_eq!(parse_link(&link("http://vc.example.org", false)).unwrap_err(), HTTPS_REQUIRED);
        assert!(parse_link("vc.example.org/room/x").is_err());
        assert!(parse_link("ftp://vc.example.org/room/x#k=1").is_err());
        let truncated = link("https://vc.example.org", false);
        assert!(parse_link(&truncated[..truncated.len() - 20]).is_err());
    }
}

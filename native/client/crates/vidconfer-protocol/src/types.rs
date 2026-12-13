//! Data types mirroring `packages/protocol/index.ts`.

use p256::ecdsa::{SigningKey, VerifyingKey};
use p256::elliptic_curve::sec1::{EncodedPoint, FromEncodedPoint};
use p256::{FieldBytes, NistP256, PublicKey};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::js::{b64url_decode, b64url_encode, is_token, is_uuid, safe_integer, truthy};
use crate::{Error, Result};

/// A P-256 public JWK. The original JSON object is kept so that it round-trips unchanged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicJwk {
    raw: Map<String, Value>,
}

impl PublicJwk {
    /// `isPublicKey(value)` followed by the curve point check of `importJWK`.
    pub fn from_value(value: &Value) -> Result<Self> {
        if !is_public_key(value) {
            return Err(Error::Key);
        }
        let jwk = PublicJwk { raw: value.as_object().cloned().ok_or(Error::Key)? };
        jwk.verifying_key()?;
        Ok(jwk)
    }
    pub fn from_verifying_key(key: &VerifyingKey) -> Self {
        let point = key.to_encoded_point(false);
        let mut raw = Map::new();
        raw.insert("kty".into(), "EC".into());
        raw.insert("crv".into(), "P-256".into());
        raw.insert("x".into(), b64url_encode(point.x().expect("uncompressed")).into());
        raw.insert("y".into(), b64url_encode(point.y().expect("uncompressed")).into());
        PublicJwk { raw }
    }
    pub fn x(&self) -> &str {
        self.raw.get("x").and_then(Value::as_str).unwrap_or_default()
    }
    pub fn y(&self) -> &str {
        self.raw.get("y").and_then(Value::as_str).unwrap_or_default()
    }
    pub fn to_value(&self) -> Value {
        Value::Object(self.raw.clone())
    }
    pub fn verifying_key(&self) -> Result<VerifyingKey> {
        let coordinate = |text: &str| -> Result<FieldBytes> {
            let bytes: [u8; 32] =
                b64url_decode(text).and_then(|b| b.try_into().ok()).ok_or(Error::Key)?;
            Ok(FieldBytes::from(bytes))
        };
        let point = EncodedPoint::<NistP256>::from_affine_coordinates(
            &coordinate(self.x())?,
            &coordinate(self.y())?,
            false,
        );
        let key: Option<PublicKey> = PublicKey::from_encoded_point(&point).into();
        Ok(VerifyingKey::from(key.ok_or(Error::Key)?))
    }
    pub fn same_key(&self, other: &PublicJwk) -> bool {
        self.x() == other.x() && self.y() == other.y()
    }
}

impl Serialize for PublicJwk {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        self.raw.serialize(s)
    }
}

/// `isPublicKey(value)` from index.ts.
pub fn is_public_key(value: &Value) -> bool {
    let Some(k) = value.as_object() else {
        return false;
    };
    let token = |name: &str| matches!(k.get(name), Some(Value::String(s)) if is_token(s));
    k.get("kty") == Some(&Value::from("EC"))
        && k.get("crv") == Some(&Value::from("P-256"))
        && token("x")
        && token("y")
        && !truthy(k.get("d"))
        && !k.contains_key("jku")
        && !truthy(k.get("x5u"))
}

/// A host's private JWK from a host link (`s` fragment parameter). A guest never has one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrivateJwk {
    raw: Map<String, Value>,
}

impl PrivateJwk {
    pub fn from_value(value: &Value) -> Result<Self> {
        Ok(PrivateJwk { raw: value.as_object().cloned().ok_or(Error::Key)? })
    }
    pub fn from_signing_key(key: &SigningKey) -> Self {
        let public = PublicJwk::from_verifying_key(key.verifying_key());
        let mut raw = public.raw;
        raw.insert("d".into(), b64url_encode(key.to_bytes()).into());
        PrivateJwk { raw }
    }
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.raw.get(name)
    }
    pub fn to_value(&self) -> Value {
        Value::Object(self.raw.clone())
    }
    pub fn signing_key(&self) -> Result<SigningKey> {
        let d = self.raw.get("d").and_then(Value::as_str).ok_or(Error::Key)?;
        let d = b64url_decode(d).filter(|b| b.len() == 32).ok_or(Error::Key)?;
        SigningKey::from_slice(&d).map_err(|_| Error::Key)
    }
}

/// `Invite` from index.ts. All values are secrets except `room_id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invite {
    pub room_id: String,
    pub secret: String,
    pub access_token: String,
    pub host_public: PublicJwk,
    pub host_token: Option<String>,
    pub host_private: Option<PrivateJwk>,
}

/// `PeerIdentity` from index.ts: a fresh per-join ES256 key and random peer/session ids.
#[derive(Clone)]
pub struct PeerIdentity {
    pub id: String,
    pub session: String,
    pub name: String,
    pub public_key: PublicJwk,
    pub private_key: SigningKey,
}

impl std::fmt::Debug for PeerIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PeerIdentity")
            .field("id", &self.id)
            .field("session", &self.session)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// `ChatMode` from index.ts: who may write in the chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ChatMode {
    #[default]
    All,
    Host,
    Off,
}

impl ChatMode {
    pub fn parse(value: &str) -> Option<ChatMode> {
        match value {
            "all" => Some(ChatMode::All),
            "host" => Some(ChatMode::Host),
            "off" => Some(ChatMode::Off),
            _ => None,
        }
    }
}

/// `WhiteboardMode` from index.ts: who may draw on the shared whiteboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum WhiteboardMode {
    #[default]
    All,
    Host,
    Off,
}

impl WhiteboardMode {
    pub fn parse(value: &str) -> Option<WhiteboardMode> {
        match value {
            "all" => Some(WhiteboardMode::All),
            "host" => Some(WhiteboardMode::Host),
            "off" => Some(WhiteboardMode::Off),
            _ => None,
        }
    }
}

/// `MediaMode` from index.ts (added with the server mode): media directly between the devices
/// (P2P mesh) or through the operator's SFU. Absent means P2P. This client only speaks P2P.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum MediaMode {
    #[default]
    P2p,
    Sfu,
}

impl MediaMode {
    pub fn parse(value: &str) -> Option<MediaMode> {
        match value {
            "p2p" => Some(MediaMode::P2p),
            "sfu" => Some(MediaMode::Sfu),
            _ => None,
        }
    }
}

/// `RoomState` from index.ts. The optional fields were added later: states, certificates
/// and commands without them stay valid and mean "no waiting room", "everybody may chat"
/// and "everybody may draw". Absent fields stay absent when serialized.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RoomState {
    pub version: i64,
    pub locked: bool,
    pub ended: bool,
    pub revoked: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_room: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat: Option<ChatMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub whiteboard: Option<WhiteboardMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<MediaMode>,
}

impl RoomState {
    /// `isRoomState(value)` from index.ts. A field is "undefined" in TypeScript only when the
    /// key is absent; JSON `null` is a different value and invalid.
    pub fn is_room_state(value: &Value) -> bool {
        let Some(s) = value.as_object() else {
            return false;
        };
        safe_integer(s.get("version")).is_some_and(|v| v >= 0)
            && matches!(s.get("locked"), Some(Value::Bool(_)))
            && matches!(s.get("ended"), Some(Value::Bool(_)))
            && matches!(s.get("revoked"), Some(Value::Array(items))
                if items.len() <= 1000
                    && items.iter().all(|x| matches!(x, Value::String(id) if is_uuid(id))))
            && matches!(s.get("waitingRoom"), None | Some(Value::Bool(_)))
            && match s.get("chat") {
                None => true,
                Some(Value::String(mode)) => ChatMode::parse(mode).is_some(),
                Some(_) => false,
            }
            && match s.get("whiteboard") {
                None => true,
                Some(Value::String(mode)) => WhiteboardMode::parse(mode).is_some(),
                Some(_) => false,
            }
            && match s.get("media") {
                None => true,
                Some(Value::String(mode)) => MediaMode::parse(mode).is_some(),
                Some(_) => false,
            }
    }
    /// The bare room state of `value` (`roomState(s)`): command fields such as `action` are
    /// dropped, absent optional fields stay absent.
    pub fn from_value(value: &Value) -> Option<RoomState> {
        if !Self::is_room_state(value) {
            return None;
        }
        let s = value.as_object()?;
        Some(RoomState {
            version: safe_integer(s.get("version"))?,
            locked: s.get("locked")?.as_bool()?,
            ended: s.get("ended")?.as_bool()?,
            revoked: s
                .get("revoked")?
                .as_array()?
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect(),
            waiting_room: s.get("waitingRoom").and_then(Value::as_bool),
            chat: s.get("chat").and_then(Value::as_str).and_then(ChatMode::parse),
            whiteboard: s.get("whiteboard").and_then(Value::as_str).and_then(WhiteboardMode::parse),
            media: s.get("media").and_then(Value::as_str).and_then(MediaMode::parse),
        })
    }
    /// `waitingRoomOn(s)`.
    pub fn waiting_room_on(&self) -> bool {
        self.waiting_room == Some(true)
    }
    /// `chatMode(s)`.
    pub fn chat_mode(&self) -> ChatMode {
        self.chat.unwrap_or_default()
    }
    /// `whiteboardMode(s)`.
    pub fn whiteboard_mode(&self) -> WhiteboardMode {
        self.whiteboard.unwrap_or_default()
    }
    /// `mediaMode(s)`.
    pub fn media_mode(&self) -> MediaMode {
        self.media.unwrap_or_default()
    }
    /// `sameState(a, b)`: equal versions, flags, settings and revocation sets.
    pub fn same(&self, other: &RoomState) -> bool {
        self.version == other.version
            && self.locked == other.locked
            && self.ended == other.ended
            && self.waiting_room_on() == other.waiting_room_on()
            && self.chat_mode() == other.chat_mode()
            && self.whiteboard_mode() == other.whiteboard_mode()
            && self.media_mode() == other.media_mode()
            && self.revoked.len() == other.revoked.len()
            && self.revoked.iter().all(|id| other.revoked.contains(id))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Host,
    Guest,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Host => "host",
            Role::Guest => "guest",
        }
    }
}

/// The claims the host signs into an admission certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Admission {
    pub room: String,
    pub peer: String,
    pub session: String,
    pub name: String,
    pub key: PublicJwk,
    pub role: Role,
    pub state: RoomState,
    /// Milliseconds since the epoch.
    pub room_expires_at: i64,
    pub exp: i64,
    pub iat: i64,
    pub jti: String,
}

/// What a guest asks the host to admit (`Pick<Admission, 'peer' | 'session' | 'name' | 'key'>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmissionRequest {
    pub peer: String,
    pub session: String,
    pub name: String,
    pub key: PublicJwk,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StreamKind {
    Camera,
    Audio,
    Screen,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamInfo {
    pub id: String,
    pub kind: StreamKind,
    pub label: String,
    pub muted: bool,
}

/// `RTCSessionDescriptionInit` as carried in a signal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionDescriptionInit {
    #[serde(rename = "type")]
    pub kind: String,
    pub sdp: String,
}

/// `RTCIceCandidateInit` (the browser sends the output of `RTCIceCandidate.toJSON()`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IceCandidateInit {
    pub candidate: String,
    #[serde(default)]
    pub sdp_mid: Option<String>,
    #[serde(default, rename = "sdpMLineIndex")]
    pub sdp_mline_index: Option<u32>,
    #[serde(default)]
    pub username_fragment: Option<String>,
}

/// `Signal` from index.ts. Exactly one of `hello`, `description` and `candidate` is set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Signal {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hello: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reset: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<SessionDescriptionInit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub candidate: Option<IceCandidateInit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub streams: Option<Vec<StreamInfo>>,
    pub room: String,
    pub from: String,
    pub to: String,
    pub from_session: String,
    pub to_session: String,
    pub sequence: i64,
}

/// A verified signal together with its token id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedSignal {
    pub signal: Signal,
    pub jti: String,
}

/// `ADMIN_ACTIONS` from index.ts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AdminAction {
    State,
    Lock,
    Unlock,
    Remove,
    End,
    WaitingRoom,
    Chat,
    Whiteboard,
    /// Renews access token and invitation secret like `Remove`, without removing anybody.
    Rotate,
    /// Switches the room between P2P and the server mode (SFU).
    Media,
}

impl AdminAction {
    pub fn parse(value: &str) -> Option<AdminAction> {
        match value {
            "state" => Some(AdminAction::State),
            "lock" => Some(AdminAction::Lock),
            "unlock" => Some(AdminAction::Unlock),
            "remove" => Some(AdminAction::Remove),
            "end" => Some(AdminAction::End),
            "waiting-room" => Some(AdminAction::WaitingRoom),
            "chat" => Some(AdminAction::Chat),
            "whiteboard" => Some(AdminAction::Whiteboard),
            "rotate" => Some(AdminAction::Rotate),
            "media" => Some(AdminAction::Media),
            _ => None,
        }
    }
}

/// `AdminCommand` from index.ts (`RoomState` fields are flattened into the command).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminCommand {
    #[serde(flatten)]
    pub state: RoomState,
    pub room: String,
    pub action: AdminAction,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub access_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secret_hash: Option<String>,
}

/// A host-signed deletion of one chat message (`VC-CHAT-DELETE`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatDeletion {
    pub peer: String,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MuteScope {
    One,
    All,
}

/// Whom a host asks to switch the microphone off (`MuteTarget`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MuteTarget {
    One { peer: String, session: String },
    All,
}

/// A verified host request to switch this device's microphone off (`VC-MUTE`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MuteRequest {
    pub id: String,
    pub scope: MuteScope,
    /// Milliseconds since the epoch.
    pub issued_at: i64,
    pub expires_at: i64,
}

/// One entry of the `iceServers` list in the relay's `hello`, after `checkIceServers`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IceServer {
    pub urls: Vec<String>,
    /// Only for TURN: time-limited REST credentials issued to authenticated members.
    pub username: String,
    pub credential: String,
}

impl IceServer {
    pub fn is_turn(&self) -> bool {
        self.urls.iter().any(|u| u.starts_with("turn:") || u.starts_with("turns:"))
    }
}

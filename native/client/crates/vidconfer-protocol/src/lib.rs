//! Rust port of the parts of `packages/protocol` (index.ts and crypto.ts) a VidConfer guest
//! needs: invitation links, per-join identities, the HS256 invitation proof, admission
//! certificates, ES256-signed signalling, renewal proofs and host administrative commands.
//!
//! The host-side functions (`verify_invitation_proof`, `issue_admission`, `sign_admin`) are
//! included as well, so the port can be cross-checked against the TypeScript implementation
//! in both directions.
//!
//! All checks mirror crypto.ts, including jose's claim validation with a clock tolerance of
//! three seconds. Divergences from JavaScript semantics are documented where they occur:
//! fields that TypeScript coerces with `String(x)` must be real strings here.

pub mod chat;
pub mod js;
pub mod jws;
mod types;
pub mod whiteboard;

use std::time::{SystemTime, UNIX_EPOCH};

use p256::ecdsa::SigningKey;
use rand_core::{OsRng, RngCore};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

pub use types::*;

use js::{
    b64url_decode, b64url_encode, is_token, is_uuid, js_string, js_trim, safe_integer, str_eq,
    truthy, utf16_len, utf16_prefix,
};
use jws::{Purpose, SignKey, VerifyKey};

pub const MAX_PARTICIPANTS: usize = 30;
pub const CERTIFICATE_SECONDS: i64 = 300;
pub const MESSAGE_SECONDS: i64 = 45;
/// A host's request to switch a microphone off is acted on right away or not at all.
pub const MUTE_SECONDS: i64 = 15;
/// Issuer and audience prefix of every token.
pub const AUD: &str = "vidconfer-v1";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Ungültige Signatur.")]
    Signature,
    #[error("Ungültige Token-Angaben.")]
    Claims,
    #[error("Token abgelaufen oder noch nicht gültig.")]
    Expired,
    #[error("Ungültiger Nachrichtentyp.")]
    Purpose,
    #[error("Ungültiger Schlüssel.")]
    Key,
    #[error("Dieser Einladungslink ist unvollständig oder ungültig.")]
    InviteIncomplete,
    #[error("Der Schlüssel im Einladungslink ist ungültig.")]
    InviteKey,
    #[error("Gastgeber-Schlüssel ungültig.")]
    HostKey,
    #[error("Gastgeberberechtigung fehlt.")]
    MissingHostAuthority,
    #[error("Einladung ungültig.")]
    InvitationProof,
    #[error("Teilnehmer nicht authentifiziert.")]
    Admission,
    #[error("Teilnahmeberechtigung nicht erneuerbar.")]
    NotRenewable,
    #[error("Signalisierung nicht authentifiziert.")]
    SignalRouting,
    #[error("DTLS-Fingerprint fehlt.")]
    Fingerprint,
    #[error("Ungültige Medienbeschreibung.")]
    Streams,
    #[error("Ungültiger ICE-Kandidat.")]
    Candidate,
    #[error("Gastgebernachricht nicht authentifiziert.")]
    Admin,
    #[error("Erneuerung nicht authentifiziert.")]
    Renewal,
    #[error("Löschung nicht vom Gastgeber signiert.")]
    ChatDeletion,
    #[error("Löschen des Whiteboards nicht vom Gastgeber signiert.")]
    WhiteboardClear,
    #[error("Der gespeicherte Konferenzzustand ist nicht vom Gastgeber signiert.")]
    RoomState,
    #[error("Stummschaltung nicht vom Gastgeber signiert.")]
    Mute,
    #[error("Die Stummschaltung gilt einem anderen Teilnehmer.")]
    MuteRecipient,
    #[error("Besitz des Sitzungsschlüssels nicht nachgewiesen.")]
    Possession,
    #[error("Nur STUN und das eigene TURN-Relay mit Zugangsdaten sind zugelassen.")]
    IceServers,
    #[error("JSON: {0}")]
    Json(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Milliseconds since the Unix epoch (`Date.now()`).
pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Seconds since the Unix epoch (`Math.floor(Date.now() / 1000)`).
pub fn now_s() -> i64 {
    now_ms().div_euclid(1000)
}

/// `cleanName(value, fallback)`: removes control characters, trims, keeps at most 60
/// UTF-16 code units and falls back for empty names.
pub fn clean_name(value: &str, fallback: &str) -> String {
    let stripped: String =
        value.chars().filter(|c| !matches!(*c, '\u{0000}'..='\u{001f}' | '\u{007f}')).collect();
    let trimmed = utf16_prefix(js_trim(&stripped), 60);
    if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// `randomSecret()`: 256 random bits, base64url.
pub fn random_secret() -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    b64url_encode(bytes)
}

/// `secretHash(value)`: base64url(SHA-256(UTF-8(value))).
pub fn secret_hash(value: &str) -> String {
    b64url_encode(Sha256::digest(value.as_bytes()))
}

/// `createHostKeys()`.
pub fn create_host_keys() -> (PublicJwk, PrivateJwk) {
    let key = SigningKey::random(&mut OsRng);
    (PublicJwk::from_verifying_key(key.verifying_key()), PrivateJwk::from_signing_key(&key))
}

/// `createIdentity(name)`: a fresh ES256 key and random v4 peer and session ids.
pub fn create_identity(name: &str) -> PeerIdentity {
    let key = SigningKey::random(&mut OsRng);
    PeerIdentity {
        id: uuid::Uuid::new_v4().to_string(),
        session: uuid::Uuid::new_v4().to_string(),
        name: clean_name(name, "Teilnehmer"),
        public_key: PublicJwk::from_verifying_key(key.verifying_key()),
        private_key: key,
    }
}

/// `parseInvite(value)`: room id from the path, secrets from the URL fragment.
pub fn parse_invite(value: &str) -> Result<Invite> {
    let url = url::Url::parse(value).map_err(|_| Error::InviteIncomplete)?;
    let room_id = url
        .path()
        .strip_prefix("/room/")
        .map(|rest| rest.strip_suffix('/').unwrap_or(rest))
        .filter(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-'))
        .map(str::to_owned);
    let params: Vec<(String, String)> =
        url::form_urlencoded::parse(url.fragment().unwrap_or_default().as_bytes())
            .into_owned()
            .collect();
    let get = |name: &str| params.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str());
    let has = |name: &str| get(name).is_some();
    let Some(room_id) = room_id.filter(|id| is_uuid(id)) else {
        return Err(Error::InviteIncomplete);
    };
    if !is_token(get("k").unwrap_or_default()) || !is_token(get("a").unwrap_or_default()) {
        return Err(Error::InviteIncomplete);
    }
    // index.ts decodes `p` byte-wise (Latin-1) and `s` as UTF-8.
    let host_public: Value = b64url_decode(get("p").unwrap_or_default())
        .map(|bytes| bytes.iter().map(|&b| b as char).collect::<String>())
        .and_then(|text| serde_json::from_str(&text).ok())
        .ok_or(Error::InviteKey)?;
    let host_private: Option<Value> = match get("s") {
        None => None,
        Some(s) => Some(
            b64url_decode(s)
                .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                .and_then(|text| serde_json::from_str(&text).ok())
                .ok_or(Error::InviteKey)?,
        ),
    };
    let private_present = truthy(host_private.as_ref());
    if !types::is_public_key(&host_public) {
        return Err(Error::HostKey);
    }
    if private_present {
        let p = host_private.as_ref().and_then(Value::as_object).ok_or(Error::HostKey)?;
        if !str_eq(p.get("kty"), "EC")
            || !str_eq(p.get("crv"), "P-256")
            || !matches!(p.get("d"), Some(Value::String(d)) if is_token(d))
            || p.get("x") != host_public.get("x")
            || p.get("y") != host_public.get("y")
        {
            return Err(Error::HostKey);
        }
    }
    if (has("h") && !is_token(get("h").unwrap_or_default())) || private_present != has("h") {
        return Err(Error::HostKey);
    }
    Ok(Invite {
        room_id,
        secret: get("k").unwrap_or_default().to_owned(),
        access_token: get("a").unwrap_or_default().to_owned(),
        host_public: PublicJwk::from_value(&host_public).map_err(|_| Error::HostKey)?,
        host_token: get("h").filter(|h| !h.is_empty()).map(str::to_owned),
        host_private: match host_private {
            Some(v) if private_present => Some(PrivateJwk::from_value(&v)?),
            _ => None,
        },
    })
}

/// `inviteUrl(invite, origin, host)`.
pub fn invite_url(invite: &Invite, origin: &str, host: bool) -> Result<String> {
    let mut url = url::Url::parse(origin)
        .and_then(|o| o.join(&format!("/room/{}", invite.room_id)))
        .map_err(|_| Error::InviteIncomplete)?;
    let mut params = url::form_urlencoded::Serializer::new(String::new());
    params.append_pair("k", &invite.secret);
    params.append_pair("a", &invite.access_token);
    params.append_pair(
        "p",
        &b64url_encode(serde_json::to_vec(&invite.host_public.to_value())?),
    );
    if let (true, Some(private), Some(token)) =
        (host, invite.host_private.as_ref(), invite.host_token.as_ref())
    {
        params.append_pair("h", token);
        params.append_pair("s", &b64url_encode(serde_json::to_vec(&private.to_value())?));
    }
    url.set_fragment(Some(&params.finish()));
    Ok(url.to_string())
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// `invitationProof(invite, identity)`: HS256 with the invitation secret.
pub fn invitation_proof(invite: &Invite, identity: &PeerIdentity) -> Result<String> {
    invitation_proof_at(invite, identity, now_s())
}

pub fn invitation_proof_at(invite: &Invite, identity: &PeerIdentity, now: i64) -> Result<String> {
    let secret = b64url_decode(&invite.secret).ok_or(Error::Key)?;
    let payload = serde_json::json!({
        "room": invite.room_id,
        "peer": identity.id,
        "session": identity.session,
        "name": identity.name,
        "key": identity.public_key,
    });
    jws::sign(object(payload), Purpose::Invite, MESSAGE_SECONDS, SignKey::Hmac(&secret), now)
}

/// `verifyInvitationProof(proof, invite)` (host side).
pub fn verify_invitation_proof(proof: &str, invite: &Invite) -> Result<AdmissionRequest> {
    verify_invitation_proof_at(proof, invite, now_s())
}

pub fn verify_invitation_proof_at(
    proof: &str,
    invite: &Invite,
    now: i64,
) -> Result<AdmissionRequest> {
    let secret = b64url_decode(&invite.secret).ok_or(Error::Key)?;
    let p = jws::verify(proof, VerifyKey::Hmac(&secret), Purpose::Invite, MESSAGE_SECONDS, None, now)?;
    let key = p.get("key").cloned().unwrap_or(Value::Null);
    match (p.get("peer"), p.get("session"), p.get("name")) {
        (Some(Value::String(peer)), Some(Value::String(session)), Some(Value::String(name)))
            if str_eq(p.get("room"), &invite.room_id)
                && is_uuid(peer)
                && is_uuid(session)
                && types::is_public_key(&key)
                && *name == clean_name(name, "Teilnehmer") =>
        {
            Ok(AdmissionRequest {
                peer: peer.clone(),
                session: session.clone(),
                name: name.clone(),
                key: PublicJwk::from_value(&key).map_err(|_| Error::InvitationProof)?,
            })
        }
        _ => Err(Error::InvitationProof),
    }
}

/// `issueAdmission(invite, peer, role, state, roomExpiry)` (host side). `room_expiry` is in
/// milliseconds.
pub fn issue_admission(
    invite: &Invite,
    peer: &AdmissionRequest,
    role: Role,
    state: &RoomState,
    room_expiry: i64,
) -> Result<String> {
    issue_admission_at(invite, peer, role, state, room_expiry, now_s())
}

pub fn issue_admission_at(
    invite: &Invite,
    peer: &AdmissionRequest,
    role: Role,
    state: &RoomState,
    room_expiry: i64,
    now: i64,
) -> Result<String> {
    let host = invite.host_private.as_ref().ok_or(Error::MissingHostAuthority)?.signing_key()?;
    let payload = serde_json::json!({
        "room": invite.room_id,
        "peer": peer.peer,
        "session": peer.session,
        "name": peer.name,
        "key": peer.key,
        "role": role,
        "state": state,
        "roomExpiresAt": room_expiry,
    });
    let seconds = CERTIFICATE_SECONDS.min(1.max(room_expiry.div_euclid(1000) - now));
    jws::sign(object(payload), Purpose::Admission, seconds, SignKey::Ecdsa(&host), now)
}

fn admission_claims(
    certificate: &str,
    host_public: &PublicJwk,
    room: &str,
    historical_at: Option<i64>,
    now_ms: i64,
) -> Result<Admission> {
    let key = host_public.verifying_key().map_err(|_| Error::Key)?;
    let p = jws::verify(
        certificate,
        VerifyKey::Ecdsa(&key),
        Purpose::Admission,
        CERTIFICATE_SECONDS,
        historical_at,
        now_ms.div_euclid(1000),
    )?;
    let key_value = p.get("key").cloned().unwrap_or(Value::Null);
    let state_value = p.get("state").cloned().unwrap_or(Value::Null);
    let room_expires_at = safe_integer(p.get("roomExpiresAt"));
    let exp = js::number(p.get("exp")).unwrap_or(f64::NAN);
    let role = match js_string(p.get("role")).as_str() {
        "host" => Some(Role::Host),
        "guest" => Some(Role::Guest),
        _ => None,
    };
    // Stricter than TypeScript: `String(p.peer)` there also accepts e.g. a one-element array.
    match (p.get("peer"), p.get("session"), p.get("name"), room_expires_at, role) {
        (
            Some(Value::String(peer)),
            Some(Value::String(session)),
            Some(Value::String(name)),
            Some(expires),
            Some(role),
        ) if str_eq(p.get("room"), room)
            && is_uuid(peer)
            && is_uuid(session)
            && types::is_public_key(&key_value)
            && *name == clean_name(name, "Teilnehmer")
            && RoomState::is_room_state(&state_value)
            && expires > now_ms - 3000
            && exp * 1000.0 <= (expires + 3000) as f64 =>
        {
            Ok(Admission {
                room: room.to_owned(),
                peer: peer.clone(),
                session: session.clone(),
                name: name.clone(),
                key: PublicJwk::from_value(&key_value).map_err(|_| Error::Admission)?,
                role,
                state: RoomState::from_value(&state_value).ok_or(Error::Admission)?,
                room_expires_at: expires,
                exp: exp as i64,
                iat: js::number(p.get("iat")).unwrap_or_default() as i64,
                jti: p.get("jti").and_then(Value::as_str).unwrap_or_default().to_owned(),
            })
        }
        _ => Err(Error::Admission),
    }
}

/// `verifyAdmission(certificate, hostPublic, room)`.
pub fn verify_admission(certificate: &str, host_public: &PublicJwk, room: &str) -> Result<Admission> {
    admission_claims(certificate, host_public, room, None, now_ms())
}

pub fn verify_admission_at(
    certificate: &str,
    host_public: &PublicJwk,
    room: &str,
    now_ms: i64,
) -> Result<Admission> {
    admission_claims(certificate, host_public, room, None, now_ms)
}

/// `verifyRenewableAdmission(certificate, hostPublic, room)`: accepts an expired certificate
/// (issued within the last 24 hours) for a host-side renewal only.
pub fn verify_renewable_admission(
    certificate: &str,
    host_public: &PublicJwk,
    room: &str,
) -> Result<Admission> {
    verify_renewable_admission_at(certificate, host_public, room, now_ms())
}

pub fn verify_renewable_admission_at(
    certificate: &str,
    host_public: &PublicJwk,
    room: &str,
    now_ms: i64,
) -> Result<Admission> {
    let untrusted = jws::decode_unverified(certificate).map_err(|_| Error::NotRenewable)?;
    let now = now_ms.div_euclid(1000);
    let iat = safe_integer(untrusted.get("iat")).ok_or(Error::NotRenewable)?;
    if iat > now + 3 || iat < now - 86_400 {
        return Err(Error::NotRenewable);
    }
    // jose receives `new Date(iat * 1000 + 1000)` and floors it to seconds.
    admission_claims(certificate, host_public, room, Some(iat + 1), now_ms)
}

fn signal_payload(signal: &Signal) -> Result<Map<String, Value>> {
    Ok(object(serde_json::to_value(signal)?))
}

/// `signSignal(identity, signal)`.
pub fn sign_signal(identity: &PeerIdentity, signal: &Signal) -> Result<String> {
    sign_signal_at(identity, signal, now_s())
}

pub fn sign_signal_at(identity: &PeerIdentity, signal: &Signal, now: i64) -> Result<String> {
    jws::sign(
        signal_payload(signal)?,
        Purpose::Signal,
        MESSAGE_SECONDS,
        SignKey::Ecdsa(&identity.private_key),
        now,
    )
}

fn valid_streams(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Array(items)) if items.len() <= 6 && items.iter().all(|s| {
        let Some(s) = s.as_object() else { return false };
        matches!(s.get("id"), Some(Value::String(id)) if utf16_len(id) < 200)
            && ["audio", "camera", "screen"].iter().any(|k| str_eq(s.get("kind"), k))
            && matches!(s.get("label"), Some(Value::String(_)))
            && matches!(s.get("muted"), Some(Value::Bool(_)))
    }))
}

/// `verifySignal(token, admission, recipient, room)`: the sender is the holder of the
/// admitted key, the signal is bound to room, both peers and both sessions.
pub fn verify_signal(
    token: &str,
    admission: &Admission,
    recipient_id: &str,
    recipient_session: &str,
    room: &str,
) -> Result<VerifiedSignal> {
    verify_signal_at(token, admission, recipient_id, recipient_session, room, now_s())
}

pub fn verify_signal_at(
    token: &str,
    admission: &Admission,
    recipient_id: &str,
    recipient_session: &str,
    room: &str,
    now: i64,
) -> Result<VerifiedSignal> {
    let key = admission.key.verifying_key()?;
    let p = jws::verify(token, VerifyKey::Ecdsa(&key), Purpose::Signal, MESSAGE_SECONDS, None, now)?;
    let present = [
        truthy(p.get("description")),
        truthy(p.get("candidate")),
        p.get("hello") == Some(&Value::Bool(true)),
    ]
    .iter()
    .filter(|x| **x)
    .count();
    if !str_eq(p.get("room"), room)
        || !str_eq(p.get("from"), &admission.peer)
        || !str_eq(p.get("to"), recipient_id)
        || !str_eq(p.get("fromSession"), &admission.session)
        || !str_eq(p.get("toSession"), recipient_session)
        || !safe_integer(p.get("sequence")).is_some_and(|s| s >= 1)
        || present != 1
    {
        return Err(Error::SignalRouting);
    }
    if truthy(p.get("description")) {
        let d = p.get("description").and_then(Value::as_object).ok_or(Error::Fingerprint)?;
        let type_ok = str_eq(d.get("type"), "offer") || str_eq(d.get("type"), "answer");
        match d.get("sdp") {
            Some(Value::String(sdp))
                if type_ok && utf16_len(sdp) <= 80_000 && js::has_sha256_fingerprint(sdp) => {}
            _ => return Err(Error::Fingerprint),
        }
        if !valid_streams(p.get("streams")) {
            return Err(Error::Streams);
        }
    }
    if truthy(p.get("candidate")) {
        match p.get("candidate").and_then(|c| c.get("candidate")) {
            Some(Value::String(c)) if utf16_len(c) <= 4096 => {}
            _ => return Err(Error::Candidate),
        }
    }
    let jti = p.get("jti").and_then(Value::as_str).unwrap_or_default().to_owned();
    let mut fields = p;
    for claim in ["iss", "aud", "iat", "nbf", "exp", "jti"] {
        fields.remove(claim);
    }
    // TypeScript ignores a falsy description/candidate and any `hello` other than `true`.
    for name in ["description", "candidate"] {
        if !truthy(fields.get(name)) {
            fields.remove(name);
        }
    }
    if fields.get("hello") != Some(&Value::Bool(true)) {
        fields.remove("hello");
    }
    if !matches!(fields.get("reset"), Some(Value::Bool(_))) {
        fields.remove("reset");
    }
    if fields.get("description").is_none() && !valid_streams(fields.get("streams")) {
        fields.remove("streams");
    }
    let signal: Signal =
        serde_json::from_value(Value::Object(fields)).map_err(|_| Error::SignalRouting)?;
    Ok(VerifiedSignal { signal, jti })
}

/// `signAdmin(invite, command)` (host side).
pub fn sign_admin(invite: &Invite, command: &AdminCommand) -> Result<String> {
    let host = invite.host_private.as_ref().ok_or(Error::MissingHostAuthority)?.signing_key()?;
    jws::sign(
        object(serde_json::to_value(command)?),
        Purpose::Admin,
        MESSAGE_SECONDS,
        SignKey::Ecdsa(&host),
        now_s(),
    )
}

/// `verifyAdmin(token, hostPublic, room)`.
pub fn verify_admin(token: &str, host_public: &PublicJwk, room: &str) -> Result<AdminCommand> {
    verify_admin_at(token, host_public, room, now_s())
}

pub fn verify_admin_at(
    token: &str,
    host_public: &PublicJwk,
    room: &str,
    now: i64,
) -> Result<AdminCommand> {
    let key = host_public.verifying_key()?;
    let p = jws::verify(token, VerifyKey::Ecdsa(&key), Purpose::Admin, MESSAGE_SECONDS, None, now)?;
    let as_value = Value::Object(p.clone());
    let action = AdminAction::parse(&js_string(p.get("action"))).ok_or(Error::Admin)?;
    let action_ok = match action {
        // Stricter than TypeScript, which also accepts non-strings via `String(x)`.
        AdminAction::Remove => {
            matches!(p.get("target"), Some(Value::String(t)) if is_uuid(t))
                && matches!(p.get("accessToken"), Some(Value::String(t)) if is_token(t))
                && matches!(p.get("secretHash"), Some(Value::String(t)) if is_token(t))
        }
        // A renewal without removal names nobody, but renews like a removal.
        AdminAction::Rotate => {
            !p.contains_key("target")
                && matches!(p.get("accessToken"), Some(Value::String(t)) if is_token(t))
                && matches!(p.get("secretHash"), Some(Value::String(t)) if is_token(t))
        }
        AdminAction::WaitingRoom => matches!(p.get("waitingRoom"), Some(Value::Bool(_))),
        AdminAction::Chat => p.get("chat").and_then(Value::as_str).and_then(ChatMode::parse).is_some(),
        AdminAction::Whiteboard => {
            p.get("whiteboard").and_then(Value::as_str).and_then(WhiteboardMode::parse).is_some()
        }
        AdminAction::Media => p.get("media").and_then(Value::as_str).and_then(MediaMode::parse).is_some(),
        _ => true,
    };
    if !str_eq(p.get("room"), room) || !RoomState::is_room_state(&as_value) || !action_ok {
        return Err(Error::Admin);
    }
    let state = RoomState::from_value(&as_value).ok_or(Error::Admin)?;
    let string = |name: &str| p.get(name).and_then(Value::as_str).map(str::to_owned);
    Ok(AdminCommand {
        state,
        room: room.to_owned(),
        action,
        target: string("target"),
        access_token: string("accessToken"),
        secret_hash: string("secretHash"),
    })
}

/// `signRoomState(invite, state)` (host side): a host-signed copy of the bare room state.
/// Unlike an admin command it never contains the readable access token of a removal, so
/// the server may keep it for a later host recovery.
pub fn sign_room_state(invite: &Invite, state: &RoomState) -> Result<String> {
    sign_room_state_at(invite, state, now_s())
}

pub fn sign_room_state_at(invite: &Invite, state: &RoomState, now: i64) -> Result<String> {
    let host = invite.host_private.as_ref().ok_or(Error::MissingHostAuthority)?.signing_key()?;
    let payload = serde_json::json!({ "room": invite.room_id, "state": state });
    jws::sign(object(payload), Purpose::State, MESSAGE_SECONDS, SignKey::Ecdsa(&host), now)
}

/// `verifyRoomState(token, hostPublic, room)`: checked at the token's own time (stored
/// states are older than 45 seconds), issued within the last 24 hours.
pub fn verify_room_state(token: &str, host_public: &PublicJwk, room: &str) -> Result<RoomState> {
    verify_room_state_at(token, host_public, room, now_s())
}

pub fn verify_room_state_at(token: &str, host_public: &PublicJwk, room: &str, now: i64) -> Result<RoomState> {
    let untrusted = jws::decode_unverified(token).map_err(|_| Error::RoomState)?;
    let iat = safe_integer(untrusted.get("iat")).ok_or(Error::RoomState)?;
    if iat > now + 3 || iat < now - 86_400 {
        return Err(Error::RoomState);
    }
    let key = host_public.verifying_key().map_err(|_| Error::RoomState)?;
    let p = jws::verify(token, VerifyKey::Ecdsa(&key), Purpose::State, MESSAGE_SECONDS, Some(iat + 1), now)
        .map_err(|_| Error::RoomState)?;
    if !str_eq(p.get("room"), room) {
        return Err(Error::RoomState);
    }
    RoomState::from_value(p.get("state").unwrap_or(&Value::Null)).ok_or(Error::RoomState)
}

/// `signRenewal(identity, room)`: fresh proof of possession of the session key.
pub fn sign_renewal(identity: &PeerIdentity, room: &str) -> Result<String> {
    sign_renewal_at(identity, room, now_s())
}

pub fn sign_renewal_at(identity: &PeerIdentity, room: &str, now: i64) -> Result<String> {
    let payload = serde_json::json!({
        "room": room,
        "peer": identity.id,
        "session": identity.session,
    });
    jws::sign(
        object(payload),
        Purpose::Renew,
        MESSAGE_SECONDS,
        SignKey::Ecdsa(&identity.private_key),
        now,
    )
}

/// `verifyRenewal(token, admission)`.
pub fn verify_renewal(token: &str, admission: &Admission) -> Result<()> {
    verify_renewal_at(token, admission, now_s())
}

pub fn verify_renewal_at(token: &str, admission: &Admission, now: i64) -> Result<()> {
    let key = admission.key.verifying_key()?;
    let p = jws::verify(token, VerifyKey::Ecdsa(&key), Purpose::Renew, MESSAGE_SECONDS, None, now)?;
    if !str_eq(p.get("room"), &admission.room)
        || !str_eq(p.get("peer"), &admission.peer)
        || !str_eq(p.get("session"), &admission.session)
    {
        return Err(Error::Renewal);
    }
    Ok(())
}

/// `signPossession(identity, room, challenge)`: proof that this signalling connection holds
/// the private session key it names, bound to the relay's random challenge for this one
/// connection. Sent as `{type:'possession', proof}` right after `hello`; the relay accepts
/// `ready` only for a certificate of exactly the proven key.
pub fn sign_possession(identity: &PeerIdentity, room: &str, challenge: &str) -> Result<String> {
    sign_possession_at(identity, room, challenge, now_s())
}

pub fn sign_possession_at(identity: &PeerIdentity, room: &str, challenge: &str, now: i64) -> Result<String> {
    let payload = serde_json::json!({
        "room": room,
        "peer": identity.id,
        "session": identity.session,
        "key": identity.public_key,
        "challenge": challenge,
    });
    jws::sign(object(payload), Purpose::Possession, MESSAGE_SECONDS, SignKey::Ecdsa(&identity.private_key), now)
}

/// `verifyPossession(token, expected)` (relay side, for tests and the cross-check): returns
/// the proven public session key.
pub fn verify_possession(token: &str, room: &str, peer: &str, session: &str, challenge: &str) -> Result<PublicJwk> {
    let untrusted = jws::decode_unverified(token).map_err(|_| Error::Possession)?;
    let key = PublicJwk::from_value(untrusted.get("key").unwrap_or(&Value::Null)).map_err(|_| Error::Possession)?;
    let verifying = key.verifying_key().map_err(|_| Error::Possession)?;
    let p = jws::verify(token, VerifyKey::Ecdsa(&verifying), Purpose::Possession, MESSAGE_SECONDS, None, now_s())
        .map_err(|_| Error::Possession)?;
    let challenge_ok = matches!(p.get("challenge"), Some(Value::String(c)) if is_token(c) && c == challenge);
    if !str_eq(p.get("room"), room)
        || !str_eq(p.get("peer"), peer)
        || !str_eq(p.get("session"), session)
        || !challenge_ok
        || !types::is_public_key(p.get("key").unwrap_or(&Value::Null))
    {
        return Err(Error::Possession);
    }
    PublicJwk::from_value(&serde_json::json!({ "kty": "EC", "crv": "P-256", "x": key.x(), "y": key.y() }))
        .map_err(|_| Error::Possession)
}

/// `signChatDeletion(invite, target)` (host side).
pub fn sign_chat_deletion(invite: &Invite, peer: &str, message: &str) -> Result<String> {
    let host = invite.host_private.as_ref().ok_or(Error::MissingHostAuthority)?.signing_key()?;
    let payload = serde_json::json!({ "room": invite.room_id, "peer": peer, "message": message });
    jws::sign(object(payload), Purpose::ChatDelete, MESSAGE_SECONDS, SignKey::Ecdsa(&host), now_s())
}

/// `verifyChatDeletion(token, hostPublic, room)`: only the host deletes chat messages.
pub fn verify_chat_deletion(token: &str, host_public: &PublicJwk, room: &str) -> Result<ChatDeletion> {
    verify_chat_deletion_at(token, host_public, room, now_s())
}

pub fn verify_chat_deletion_at(
    token: &str,
    host_public: &PublicJwk,
    room: &str,
    now: i64,
) -> Result<ChatDeletion> {
    let key = host_public.verifying_key().map_err(|_| Error::ChatDeletion)?;
    let p = jws::verify(token, VerifyKey::Ecdsa(&key), Purpose::ChatDelete, MESSAGE_SECONDS, None, now)?;
    match (p.get("peer"), p.get("message")) {
        (Some(Value::String(peer)), Some(Value::String(message)))
            if str_eq(p.get("room"), room) && is_uuid(peer) && is_uuid(message) =>
        {
            Ok(ChatDeletion { peer: peer.clone(), message: message.clone() })
        }
        _ => Err(Error::ChatDeletion),
    }
}

/// `signMute(invite, target)` (host side).
pub fn sign_mute(invite: &Invite, target: &MuteTarget) -> Result<String> {
    let host = invite.host_private.as_ref().ok_or(Error::MissingHostAuthority)?.signing_key()?;
    let payload = match target {
        MuteTarget::All => serde_json::json!({ "room": invite.room_id, "scope": "all" }),
        MuteTarget::One { peer, session } => serde_json::json!({
            "room": invite.room_id, "scope": "one", "peer": peer, "session": session,
        }),
    };
    jws::sign(object(payload), Purpose::Mute, MUTE_SECONDS, SignKey::Ecdsa(&host), now_s())
}

/// `verifyMute(token, hostPublic, room, recipient)`: the host asks this device (or every
/// guest) to switch its own microphone off. Fails unless the host signed it for this room
/// and for this recipient.
pub fn verify_mute(
    token: &str,
    host_public: &PublicJwk,
    room: &str,
    recipient_id: &str,
    recipient_session: &str,
) -> Result<MuteRequest> {
    verify_mute_at(token, host_public, room, recipient_id, recipient_session, now_s())
}

pub fn verify_mute_at(
    token: &str,
    host_public: &PublicJwk,
    room: &str,
    recipient_id: &str,
    recipient_session: &str,
    now: i64,
) -> Result<MuteRequest> {
    let key = host_public.verifying_key().map_err(|_| Error::Mute)?;
    let p = jws::verify(token, VerifyKey::Ecdsa(&key), Purpose::Mute, MUTE_SECONDS, None, now)
        .map_err(|_| Error::Mute)?;
    let uuid = |name: &str| matches!(p.get(name), Some(Value::String(v)) if is_uuid(v));
    let scope = match p.get("scope") {
        Some(Value::String(s)) if s == "all" && !p.contains_key("peer") && !p.contains_key("session") => {
            MuteScope::All
        }
        Some(Value::String(s)) if s == "one" && uuid("peer") && uuid("session") => MuteScope::One,
        _ => return Err(Error::Mute),
    };
    if !str_eq(p.get("room"), room) || !uuid("jti") {
        return Err(Error::Mute);
    }
    if scope == MuteScope::One
        && (!str_eq(p.get("peer"), recipient_id) || !str_eq(p.get("session"), recipient_session))
    {
        return Err(Error::MuteRecipient);
    }
    Ok(MuteRequest {
        id: p.get("jti").and_then(Value::as_str).unwrap_or_default().to_owned(),
        scope,
        issued_at: (js::number(p.get("iat")).unwrap_or_default() as i64) * 1000,
        expires_at: (js::number(p.get("exp")).unwrap_or_default() as i64) * 1000,
    })
}

/// `checkIceServers(servers)` from mesh.ts: only STUN without credentials, or TURN with the
/// time-limited credentials the relay issues to authenticated members. Anything else (other
/// schemes, credentials on STUN, whitespace in URLs) refuses the whole list.
pub fn check_ice_servers(servers: &Value) -> Result<Vec<IceServer>> {
    let list = servers.as_array().ok_or(Error::IceServers)?;
    let mut out = Vec::with_capacity(list.len());
    for server in list {
        let s = server.as_object().ok_or(Error::IceServers)?;
        // `[s.urls].flat()`: a string or an array of strings.
        let urls: Vec<String> = match s.get("urls") {
            Some(Value::String(u)) => vec![u.clone()],
            Some(Value::Array(items)) => items
                .iter()
                .map(|u| u.as_str().map(str::to_owned).ok_or(Error::IceServers))
                .collect::<Result<_>>()?,
            _ => return Err(Error::IceServers),
        };
        if urls.is_empty() || urls.iter().any(|u| u.chars().any(|c| js::is_js_whitespace(c))) {
            return Err(Error::IceServers);
        }
        let scheme = |u: &str, a: &str, b: &str| {
            [a, b].iter().any(|p| u.strip_prefix(p).is_some_and(|rest| !rest.is_empty()))
        };
        let text = |name: &str| match s.get(name) {
            Some(Value::String(v)) if !v.is_empty() => Some(v.clone()),
            _ => None,
        };
        if urls.iter().all(|u| scheme(u, "stun:", "stuns:")) {
            if truthy(s.get("username")) || truthy(s.get("credential")) {
                return Err(Error::IceServers);
            }
            out.push(IceServer { urls, username: String::new(), credential: String::new() });
        } else if urls.iter().all(|u| scheme(u, "turn:", "turns:")) {
            match (text("username"), text("credential")) {
                (Some(username), Some(credential)) => {
                    out.push(IceServer { urls, username, credential })
                }
                _ => return Err(Error::IceServers),
            }
        } else {
            return Err(Error::IceServers);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests;

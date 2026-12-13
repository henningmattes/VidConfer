//! Helper for `interop/crosscheck.ts`: reads one JSON request from stdin and writes one JSON
//! response to stdout.
//!
//! * `{"command":"verify", ...}` verifies tokens produced by the TypeScript implementation.
//! * `{"command":"produce", ...}` produces tokens for the TypeScript implementation to verify.

use std::io::Read;

use serde_json::{json, Value};
use vidconfer_protocol::*;

fn main() {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).expect("stdin");
    let request: Value = serde_json::from_str(&input).expect("request JSON");
    let response = match request["command"].as_str() {
        Some("verify") => verify(&request),
        Some("produce") => produce(&request),
        other => panic!("unknown command {other:?}"),
    };
    println!("{}", serde_json::to_string(&response).unwrap());
}

fn admission_json(a: &Admission) -> Value {
    json!({
        "room": a.room, "peer": a.peer, "session": a.session, "name": a.name,
        "key": a.key, "role": a.role, "state": a.state,
        "roomExpiresAt": a.room_expires_at, "exp": a.exp, "iat": a.iat, "jti": a.jti,
    })
}

fn verify(request: &Value) -> Value {
    let host_invite = parse_invite(request["hostLink"].as_str().unwrap()).expect("host link");
    let guest_invite = parse_invite(request["guestLink"].as_str().unwrap()).expect("guest link");
    let room = guest_invite.room_id.clone();
    let mut results = Vec::new();
    for case in request["cases"].as_array().unwrap() {
        let token = case["token"].as_str().unwrap_or_default();
        let outcome: std::result::Result<Value, String> = match case["kind"].as_str().unwrap() {
            "invitationProof" => verify_invitation_proof(token, &guest_invite)
                .map(|r| json!({ "peer": r.peer, "session": r.session, "name": r.name, "key": r.key }))
                .map_err(|e| e.to_string()),
            "admission" => verify_admission(token, &guest_invite.host_public, &room)
                .map(|a| admission_json(&a))
                .map_err(|e| e.to_string()),
            "renewableAdmission" => {
                verify_renewable_admission(token, &guest_invite.host_public, &room)
                    .map(|a| admission_json(&a))
                    .map_err(|e| e.to_string())
            }
            "signal" => verify_admission(
                case["certificate"].as_str().unwrap(),
                &guest_invite.host_public,
                &room,
            )
            .and_then(|admission| {
                verify_signal(
                    token,
                    &admission,
                    case["recipient"]["id"].as_str().unwrap(),
                    case["recipient"]["session"].as_str().unwrap(),
                    &room,
                )
            })
            .map(|v| json!({ "signal": v.signal, "jti": v.jti }))
            .map_err(|e| e.to_string()),
            "renewal" => verify_renewable_admission(
                case["certificate"].as_str().unwrap(),
                &guest_invite.host_public,
                &room,
            )
            .and_then(|admission| verify_renewal(token, &admission))
            .map(|_| Value::Null)
            .map_err(|e| e.to_string()),
            "admin" => verify_admin(token, &guest_invite.host_public, &room)
                .map(|c| serde_json::to_value(c).unwrap())
                .map_err(|e| e.to_string()),
            "roomState" => verify_room_state(token, &guest_invite.host_public, &room)
                .map(|s| serde_json::to_value(s).unwrap())
                .map_err(|e| e.to_string()),
            "chatDeletion" => verify_chat_deletion(token, &guest_invite.host_public, &room)
                .map(|d| json!({ "peer": d.peer, "message": d.message }))
                .map_err(|e| e.to_string()),
            "mute" => verify_mute(
                token,
                &guest_invite.host_public,
                &room,
                case["recipient"]["id"].as_str().unwrap(),
                case["recipient"]["session"].as_str().unwrap(),
            )
            .map(|m| json!({ "id": m.id, "scope": m.scope, "issuedAt": m.issued_at, "expiresAt": m.expires_at }))
            .map_err(|e| e.to_string()),
            "possession" => verify_possession(
                token,
                &room,
                case["peer"].as_str().unwrap(),
                case["session"].as_str().unwrap(),
                case["challenge"].as_str().unwrap(),
            )
            .map(|key| key.to_value())
            .map_err(|e| e.to_string()),
            "chatPayload" => vidconfer_protocol::chat::parse_chat_payload(&case["payload"])
                .map(|p| serde_json::to_value(p).unwrap())
                .ok_or_else(|| "invalid".to_owned()),
            "iceServers" => check_ice_servers(&case["servers"])
                .map(|s| serde_json::to_value(s).unwrap())
                .map_err(|e| e.to_string()),
            "wbMessage" => wb_message(&case["payload"]).ok_or_else(|| "invalid".to_owned()),
            "wbClear" => whiteboard::verify_whiteboard_clear(token, &guest_invite.host_public, &room)
                .map(|c| json!({ "id": c.id, "issuedAt": c.issued_at }))
                .map_err(|e| e.to_string()),
            "wbParts" => Ok(wb_parts(case)),
            other => panic!("unknown case kind {other}"),
        };
        results.push(match outcome {
            Ok(value) => json!({ "name": case["name"], "ok": true, "value": value }),
            Err(error) => json!({ "name": case["name"], "ok": false, "error": error }),
        });
    }
    json!({
        "results": results,
        "hostInvite": {
            "roomId": host_invite.room_id, "secret": host_invite.secret,
            "accessToken": host_invite.access_token, "hostPublic": host_invite.host_public,
            "hostToken": host_invite.host_token,
            "hostPrivate": host_invite.host_private.as_ref().map(|p| p.to_value()),
        },
        "guestInvite": {
            "roomId": guest_invite.room_id, "secret": guest_invite.secret,
            "accessToken": guest_invite.access_token, "hostPublic": guest_invite.host_public,
            "hostToken": guest_invite.host_token,
            "hostPrivate": guest_invite.host_private.as_ref().map(|p| p.to_value()),
        },
        "cleanNames": request["names"].as_array().map(|names| names.iter()
            .map(|n| clean_name(n.as_str().unwrap_or_default(), "Teilnehmer")).collect::<Vec<_>>()),
    })
}

fn produce(request: &Value) -> Value {
    let invite = parse_invite(request["hostLink"].as_str().unwrap()).expect("host link");
    let origin = request["origin"].as_str().unwrap();
    let recipient_id = request["recipient"]["id"].as_str().unwrap();
    let recipient_session = request["recipient"]["session"].as_str().unwrap();
    let identity = create_identity(request["name"].as_str().unwrap_or("Rust"));
    let proof = invitation_proof(&invite, &identity).unwrap();
    // The Rust port also covers the host side: verify its own proof and issue a certificate.
    let admission_request = verify_invitation_proof(&proof, &invite).unwrap();
    let certificate = issue_admission(
        &invite,
        &admission_request,
        Role::Guest,
        &RoomState::default(),
        request["roomExpiresAt"].as_i64().unwrap(),
    )
    .unwrap();
    let count = request["signals"].as_u64().unwrap_or(8);
    let mut signals = Vec::new();
    for sequence in 1..=count as i64 {
        let mut signal = Signal {
            room: invite.room_id.clone(),
            from: identity.id.clone(),
            to: recipient_id.to_owned(),
            from_session: identity.session.clone(),
            to_session: recipient_session.to_owned(),
            sequence,
            ..Default::default()
        };
        match sequence % 3 {
            1 => signal.hello = Some(true),
            2 => {
                signal.description = Some(SessionDescriptionInit {
                    kind: "offer".into(),
                    sdp: "v=0\r\no=- 1 2 IN IP4 127.0.0.1\r\na=fingerprint:sha-256 0A:1B:2C\r\n".into(),
                });
                signal.streams = Some(vec![StreamInfo {
                    id: "rust-camera".into(),
                    kind: StreamKind::Camera,
                    label: "Kamera".into(),
                    muted: false,
                }]);
            }
            _ => {
                signal.candidate = Some(IceCandidateInit {
                    candidate: "candidate:1 1 udp 2122260223 192.0.2.1 50000 typ host ufrag abcd"
                        .into(),
                    sdp_mid: Some("0".into()),
                    sdp_mline_index: Some(0),
                    username_fragment: Some("abcd".into()),
                })
            }
        }
        let token = sign_signal(&identity, &signal).unwrap();
        signals.push(json!({ "signal": signal, "token": token }));
    }
    let command = AdminCommand {
        state: RoomState { version: 1, locked: true, ..Default::default() },
        room: invite.room_id.clone(),
        action: AdminAction::Lock,
        target: None,
        access_token: None,
        secret_hash: None,
    };
    let settings = AdminCommand {
        state: RoomState {
            version: 3,
            locked: true,
            revoked: vec![recipient_id.to_owned()],
            waiting_room: Some(true),
            chat: Some(ChatMode::Host),
            whiteboard: Some(WhiteboardMode::Off),
            ..Default::default()
        },
        room: invite.room_id.clone(),
        action: AdminAction::Chat,
        target: None,
        access_token: None,
        secret_hash: None,
    };
    let chat_message = uuid::Uuid::new_v4().to_string();
    let rotate = AdminCommand {
        state: RoomState { version: 4, locked: true, revoked: vec![recipient_id.to_owned()], ..Default::default() },
        room: invite.room_id.clone(),
        action: AdminAction::Rotate,
        target: None,
        access_token: Some(random_secret()),
        secret_hash: Some(secret_hash(&random_secret())),
    };
    let new_secret = random_secret();
    let remove = AdminCommand {
        state: RoomState { version: 2, locked: true, revoked: vec![recipient_id.to_owned()], ..Default::default() },
        room: invite.room_id.clone(),
        action: AdminAction::Remove,
        target: Some(recipient_id.to_owned()),
        access_token: Some(random_secret()),
        secret_hash: Some(secret_hash(&new_secret)),
    };
    json!({
        "identity": {
            "id": identity.id, "session": identity.session, "name": identity.name,
            "publicKey": identity.public_key,
        },
        "proof": proof,
        "certificate": certificate,
        "signals": signals,
        "renewal": sign_renewal(&identity, &invite.room_id).unwrap(),
        "admin": [
            { "command": command, "token": sign_admin(&invite, &command).unwrap() },
            { "command": remove, "token": sign_admin(&invite, &remove).unwrap() },
            { "command": settings, "token": sign_admin(&invite, &settings).unwrap() },
        ],
        "chatDeletion": sign_chat_deletion(&invite, recipient_id, &chat_message).unwrap(),
        "chatMessage": chat_message,
        "muteOne": sign_mute(&invite, &MuteTarget::One {
            peer: recipient_id.to_owned(),
            session: recipient_session.to_owned(),
        }).unwrap(),
        "muteAll": sign_mute(&invite, &MuteTarget::All).unwrap(),
        "whiteboardClear": whiteboard::sign_whiteboard_clear(&invite).unwrap(),
        "roomState": sign_room_state(&invite, &RoomState { version: 7, locked: true, waiting_room: Some(true), chat: Some(ChatMode::Host), ..Default::default() }).unwrap(),
        "possession": sign_possession(&identity, &invite.room_id, request["challenge"].as_str().unwrap()).unwrap(),
        "rotate": { "command": rotate, "token": sign_admin(&invite, &rotate).unwrap() },
        "secretHash": { "input": new_secret, "hash": secret_hash(&new_secret) },
        "guestLink": invite_url(&invite, origin, false).unwrap(),
        "hostLink": invite_url(&invite, origin, true).unwrap(),
    })
}

/// Parses a whiteboard message like the receivers do; `None` if it is invalid.
fn wb_message(payload: &Value) -> Option<Value> {
    use whiteboard::*;
    let value = match payload["type"].as_str()? {
        "wb-stroke" => serde_json::to_value(parse_stroke_part(payload)?),
        "wb-remove" => Ok(json!({ "type": "wb-remove", "id": parse_stroke_removal(payload)? })),
        "wb-sync" => Ok(json!({ "type": "wb-sync", "id": parse_sync_request(payload)? })),
        "wb-clear" => Ok(json!({ "type": "wb-clear", "token": parse_whiteboard_clear(payload)? })),
        "wb-snapshot" => serde_json::to_value(parse_snapshot_part(payload)?),
        "wb-own" => serde_json::to_value(parse_own_part(payload)?),
        _ => return None,
    };
    value.ok()
}

/// `snapshotParts` or `ownParts` of the given strokes, for a byte-exact comparison.
fn wb_parts(case: &Value) -> Value {
    use whiteboard::*;
    let points = |s: &Value| s["points"].as_array().unwrap().iter().map(|p| p.as_u64().unwrap() as u16).collect::<Vec<_>>();
    let text = |s: &Value, k: &str| s[k].as_str().unwrap().to_owned();
    let number = |s: &Value, k: &str| s[k].as_u64().unwrap();
    let cleared: Vec<String> = case["cleared"].as_array().unwrap().iter().map(|c| c.as_str().unwrap().to_owned()).collect();
    let strokes = case["strokes"].as_array().unwrap();
    if case["own"] == true {
        let strokes: Vec<OwnStroke> = strokes
            .iter()
            .map(|s| OwnStroke {
                id: text(s, "id"),
                color: number(s, "color") as u8,
                width: number(s, "width") as u8,
                points: points(s),
                next: number(s, "next") as u32,
            })
            .collect();
        serde_json::to_value(own_parts(&strokes, &cleared)).unwrap()
    } else {
        let strokes: Vec<SnapshotStroke> = strokes
            .iter()
            .map(|s| SnapshotStroke {
                author: text(s, "author"),
                id: text(s, "id"),
                color: number(s, "color") as u8,
                width: number(s, "width") as u8,
                points: points(s),
            })
            .collect();
        serde_json::to_value(snapshot_parts(&strokes, &cleared, case["request"].as_str().unwrap())).unwrap()
    }
}

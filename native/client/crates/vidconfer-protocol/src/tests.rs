//! Port of tests/crypto.test.ts plus checks specific to the Rust implementation.

use super::*;
use crate::jws::{sign, Purpose, SignKey};
use base64::Engine;

fn state() -> RoomState {
    RoomState::default()
}

struct Fixture {
    invite: Invite,
    alice: PeerIdentity,
    bob: PeerIdentity,
    certificate: String,
    admission: Admission,
    signal: Signal,
}

fn fixture() -> Fixture {
    let (host_public, host_private) = create_host_keys();
    let invite = Invite {
        room_id: uuid::Uuid::new_v4().to_string(),
        secret: random_secret(),
        access_token: random_secret(),
        host_public,
        host_private: Some(host_private),
        host_token: Some(random_secret()),
    };
    let alice = create_identity("Alice");
    let bob = create_identity("Bob");
    let proof = invitation_proof(&invite, &alice).unwrap();
    let request = verify_invitation_proof(&proof, &invite).unwrap();
    let certificate =
        issue_admission(&invite, &request, Role::Guest, &state(), now_ms() + 60_000).unwrap();
    let admission = verify_admission(&certificate, &invite.host_public, &invite.room_id).unwrap();
    let signal = Signal {
        room: invite.room_id.clone(),
        from: alice.id.clone(),
        to: bob.id.clone(),
        from_session: alice.session.clone(),
        to_session: bob.session.clone(),
        sequence: 1,
        description: Some(SessionDescriptionInit {
            kind: "offer".into(),
            sdp: "v=0\r\na=fingerprint:sha-256 AA:BB:CC:DD\r\n".into(),
        }),
        streams: Some(vec![]),
        ..Default::default()
    };
    Fixture { invite, alice, bob, certificate, admission, signal }
}

fn tamper(token: &str, edit: impl FnOnce(&mut serde_json::Value)) -> String {
    let mut pieces: Vec<String> = token.split('.').map(str::to_owned).collect();
    let mut payload: serde_json::Value =
        serde_json::from_slice(&js::b64url_decode(&pieces[1]).unwrap()).unwrap();
    edit(&mut payload);
    pieces[1] = js::b64url_encode(serde_json::to_vec(&payload).unwrap());
    pieces.join(".")
}

#[test]
fn guest_invitations_cannot_expose_host_authority_and_round_trip() {
    let f = fixture();
    let guest_url = invite_url(&f.invite, "https://vc.example", false).unwrap();
    assert!(!guest_url.contains('?'));
    assert_eq!(parse_invite(&guest_url).unwrap().host_private, None);
    assert!(!guest_url.contains(f.invite.host_token.as_deref().unwrap()));
    let host_url = invite_url(&f.invite, "https://vc.example", true).unwrap();
    assert_eq!(parse_invite(&host_url).unwrap(), f.invite);
}

#[test]
fn invalid_links_are_rejected() {
    let f = fixture();
    let url = invite_url(&f.invite, "https://vc.example", false).unwrap();
    assert!(parse_invite(&url.replace("/room/", "/raum/")).is_err());
    assert!(parse_invite(&url.replace("k=", "x=")).is_err());
    // A host token without the private key (or vice versa) is refused.
    assert!(parse_invite(&format!("{url}&h={}", random_secret())).is_err());
    let host_url = invite_url(&f.invite, "https://vc.example", true).unwrap();
    let without_h: String = host_url
        .split('&')
        .filter(|part| !part.starts_with("h="))
        .collect::<Vec<_>>()
        .join("&");
    assert!(parse_invite(&without_h).is_err());
}

#[test]
fn unknown_and_rotated_invitation_secrets_fail() {
    let f = fixture();
    let proof = invitation_proof(&f.invite, &f.alice).unwrap();
    let rotated = Invite { secret: random_secret(), ..f.invite.clone() };
    assert!(verify_invitation_proof(&proof, &rotated).is_err());
    let other_room = Invite { room_id: uuid::Uuid::new_v4().to_string(), ..f.invite.clone() };
    assert!(verify_invitation_proof(&proof, &other_room).is_err());
}

#[test]
fn admission_is_pinned_to_host_key_and_room_and_cannot_use_hs256() {
    let f = fixture();
    let (other_host, _) = create_host_keys();
    assert!(verify_admission(&f.certificate, &other_host, &f.invite.room_id).is_err());
    assert!(verify_admission(
        &f.certificate,
        &f.invite.host_public,
        &uuid::Uuid::new_v4().to_string()
    )
    .is_err());
    // An HS256 token keyed with the invite secret must never pass as an admission.
    use hmac::{Hmac, Mac};
    let mut claims = jws::decode_unverified(&f.certificate).unwrap();
    claims.insert("role".into(), "host".into());
    let input = format!(
        "{}.{}",
        js::b64url_encode(br#"{"alg":"HS256","typ":"VC-ADMISSION"}"#),
        js::b64url_encode(serde_json::to_vec(&claims).unwrap())
    );
    let mut mac = Hmac::<Sha256>::new_from_slice(f.invite.secret.as_bytes()).unwrap();
    mac.update(input.as_bytes());
    let forged = format!("{input}.{}", js::b64url_encode(mac.finalize().into_bytes()));
    assert!(verify_admission(&forged, &f.invite.host_public, &f.invite.room_id).is_err());
    // The same claims signed by the host verify, so the rejection above is about HS256.
    let genuine = sign(claims, Purpose::Admission, 60, SignKey::Ecdsa(
        &f.invite.host_private.as_ref().unwrap().signing_key().unwrap()), now_s()).unwrap();
    assert!(verify_admission(&genuine, &f.invite.host_public, &f.invite.room_id).is_ok());
}

#[test]
fn signed_sdp_authenticates_fingerprint_and_routing() {
    let f = fixture();
    let token = sign_signal(&f.alice, &f.signal).unwrap();
    let verified =
        verify_signal(&token, &f.admission, &f.bob.id, &f.bob.session, &f.invite.room_id).unwrap();
    assert_eq!(verified.signal, f.signal);
    for field in ["room", "from", "to", "fromSession", "toSession"] {
        let mut signal = serde_json::to_value(&f.signal).unwrap();
        signal[field] = uuid::Uuid::new_v4().to_string().into();
        let signal: Signal = serde_json::from_value(signal).unwrap();
        let token = sign_signal(&f.alice, &signal).unwrap();
        assert!(
            verify_signal(&token, &f.admission, &f.bob.id, &f.bob.session, &f.invite.room_id)
                .is_err(),
            "{field}"
        );
    }
    let modified = tamper(&token, |p| {
        let sdp = p["description"]["sdp"].as_str().unwrap().replace("AA:BB", "11:22");
        p["description"]["sdp"] = sdp.into();
    });
    assert!(verify_signal(&modified, &f.admission, &f.bob.id, &f.bob.session, &f.invite.room_id)
        .is_err());
}

#[test]
fn unsigned_sender_missing_fingerprint_conflicts_and_ice_tampering_are_rejected() {
    let f = fixture();
    let room = &f.invite.room_id;
    let by_bob = sign_signal(&f.bob, &f.signal).unwrap();
    assert!(verify_signal(&by_bob, &f.admission, &f.bob.id, &f.bob.session, room).is_err());
    let mut no_fingerprint = f.signal.clone();
    no_fingerprint.description = Some(SessionDescriptionInit { kind: "offer".into(), sdp: "v=0\r\n".into() });
    let token = sign_signal(&f.alice, &no_fingerprint).unwrap();
    assert!(verify_signal(&token, &f.admission, &f.bob.id, &f.bob.session, room).is_err());
    let mut conflicting = f.signal.clone();
    conflicting.hello = Some(true);
    let token = sign_signal(&f.alice, &conflicting).unwrap();
    assert!(verify_signal(&token, &f.admission, &f.bob.id, &f.bob.session, room).is_err());
    let mut ice = f.signal.clone();
    ice.description = None;
    ice.candidate = Some(IceCandidateInit {
        candidate: "candidate:1 1 udp 1 127.0.0.1 1234 typ host".into(),
        sdp_mid: None,
        sdp_mline_index: None,
        username_fragment: None,
    });
    let token = sign_signal(&f.alice, &ice).unwrap();
    assert!(verify_signal(&token, &f.admission, &f.bob.id, &f.bob.session, room).is_ok());
    let tampered = tamper(&token, |p| {
        let c = format!("{} tampered", p["candidate"]["candidate"].as_str().unwrap());
        p["candidate"]["candidate"] = c.into();
    });
    assert!(verify_signal(&tampered, &f.admission, &f.bob.id, &f.bob.session, room).is_err());
    let mut zero = f.signal.clone();
    zero.sequence = 0;
    let token = sign_signal(&f.alice, &zero).unwrap();
    assert!(verify_signal(&token, &f.admission, &f.bob.id, &f.bob.session, room).is_err());
}

#[test]
fn purpose_separation_and_host_only_admin() {
    let f = fixture();
    let command = AdminCommand {
        state: RoomState { version: 1, locked: true, ..state() },
        room: f.invite.room_id.clone(),
        action: AdminAction::Lock,
        target: None,
        access_token: None,
        secret_hash: None,
    };
    let token = sign_admin(&f.invite, &command).unwrap();
    assert!(verify_admin(&token, &f.invite.host_public, &f.invite.room_id).unwrap().state.locked);
    assert!(verify_admin(&f.certificate, &f.invite.host_public, &f.invite.room_id).is_err());
    assert!(verify_signal(&token, &f.admission, &f.bob.id, &f.bob.session, &f.invite.room_id)
        .is_err());
    let guest_invite = Invite { host_private: None, ..f.invite.clone() };
    assert!(sign_admin(&guest_invite, &command).is_err());
    verify_renewal(&sign_renewal(&f.alice, &f.invite.room_id).unwrap(), &f.admission).unwrap();
    assert!(verify_renewal(&sign_renewal(&f.bob, &f.invite.room_id).unwrap(), &f.admission).is_err());
}

#[test]
fn expired_admission_is_rejected_but_renewable_and_names_are_inert() {
    let f = fixture();
    let request = AdmissionRequest {
        peer: f.alice.id.clone(),
        session: f.alice.session.clone(),
        name: f.alice.name.clone(),
        key: f.alice.public_key.clone(),
    };
    let now = now_ms();
    let host = f.invite.host_private.as_ref().unwrap().signing_key().unwrap();
    let claims = jws::decode_unverified(&f.certificate).unwrap();
    // Issued 200 s ago with a 100 s lifetime: expired now, renewable for 24 hours.
    let expired =
        sign(claims.clone(), Purpose::Admission, 100, SignKey::Ecdsa(&host), now / 1000 - 200)
            .unwrap();
    assert!(verify_admission_at(&expired, &f.invite.host_public, &f.invite.room_id, now).is_err());
    let historical =
        verify_renewable_admission(&expired, &f.invite.host_public, &f.invite.room_id).unwrap();
    verify_renewal(&sign_renewal(&f.alice, &f.invite.room_id).unwrap(), &historical).unwrap();
    let (other_host, _) = create_host_keys();
    assert!(verify_renewable_admission(&expired, &other_host, &f.invite.room_id).is_err());
    let future =
        sign(claims, Purpose::Admission, 120, SignKey::Ecdsa(&host), now / 1000 + 120).unwrap();
    assert!(verify_admission(&future, &f.invite.host_public, &f.invite.room_id).is_err());
    let script = AdmissionRequest { name: "<script>alert(1)</script>".into(), ..request };
    let text = issue_admission(&f.invite, &script, Role::Guest, &state(), now + 60_000).unwrap();
    assert!(verify_admission(&text, &f.invite.host_public, &f.invite.room_id)
        .unwrap()
        .name
        .starts_with("<script>"));
    let broken = format!("{}XX", &f.certificate[..f.certificate.len() - 2]);
    assert!(verify_admission(&broken, &f.invite.host_public, &f.invite.room_id).is_err());
}

#[test]
fn certificate_lifetime_is_capped_by_room_expiry() {
    let f = fixture();
    let p = jws::decode_unverified(&f.certificate).unwrap();
    let lifetime = p["exp"].as_i64().unwrap() - p["iat"].as_i64().unwrap();
    assert!((59..=61).contains(&lifetime), "{lifetime}");
    assert_eq!(p["iss"], AUD);
    assert_eq!(p["aud"], "vidconfer-v1:VC-ADMISSION");
}

#[test]
fn signature_encoding_is_raw_r_s() {
    let f = fixture();
    let token = sign_renewal(&f.alice, &f.invite.room_id).unwrap();
    let signature = token.rsplit('.').next().unwrap();
    assert_eq!(base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(signature).unwrap().len(), 64);
}

#[test]
fn room_state_settings_round_trip_and_stay_absent() {
    let old: serde_json::Value =
        serde_json::json!({ "version": 3, "locked": false, "ended": false, "revoked": [] });
    let state = RoomState::from_value(&old).unwrap();
    assert_eq!(state.waiting_room, None);
    assert_eq!(state.chat_mode(), ChatMode::All);
    assert_eq!(state.whiteboard_mode(), WhiteboardMode::All);
    assert_eq!(serde_json::to_value(&state).unwrap(), old);
    let new = serde_json::json!({
        "version": 4, "locked": true, "ended": false, "revoked": [],
        "waitingRoom": true, "chat": "host", "whiteboard": "off", "media": "sfu",
    });
    let state = RoomState::from_value(&new).unwrap();
    assert!(state.waiting_room_on());
    assert_eq!(state.chat_mode(), ChatMode::Host);
    assert_eq!(state.whiteboard_mode(), WhiteboardMode::Off);
    assert_eq!(state.media_mode(), MediaMode::Sfu);
    assert_eq!(serde_json::to_value(&state).unwrap(), new);
    for (field, value) in [
        ("waitingRoom", serde_json::Value::Null),
        ("waitingRoom", "yes".into()),
        ("chat", "everyone".into()),
        ("chat", serde_json::Value::Null),
        ("whiteboard", 1.into()),
        ("media", "mesh".into()),
        ("media", serde_json::Value::Null),
    ] {
        let mut bad = new.clone();
        bad[field] = value;
        assert!(!RoomState::is_room_state(&bad), "{field}");
    }
    // `sameState` treats an absent setting like its default.
    let mut a = RoomState::from_value(&old).unwrap();
    let mut b = a.clone();
    b.chat = Some(ChatMode::All);
    b.waiting_room = Some(false);
    assert!(a.same(&b));
    b.media = Some(MediaMode::P2p);
    assert!(a.same(&b));
    b.media = Some(MediaMode::Sfu);
    assert!(!a.same(&b));
    b.media = None;
    b.whiteboard = Some(WhiteboardMode::Host);
    assert!(!a.same(&b));
    a.revoked = vec![uuid::Uuid::new_v4().to_string()];
    assert!(!a.same(&RoomState::from_value(&old).unwrap()));
}

#[test]
fn newer_admin_actions_need_their_setting() {
    let f = fixture();
    let room = &f.invite.room_id;
    let base = RoomState { version: 1, ..state() };
    let command = |action, state: RoomState| AdminCommand {
        state,
        room: room.clone(),
        action,
        target: None,
        access_token: None,
        secret_hash: None,
    };
    let ok = [
        command(AdminAction::WaitingRoom, RoomState { waiting_room: Some(true), ..base.clone() }),
        command(AdminAction::Chat, RoomState { chat: Some(ChatMode::Off), ..base.clone() }),
        command(AdminAction::Whiteboard, RoomState { whiteboard: Some(WhiteboardMode::Host), ..base.clone() }),
        command(AdminAction::Media, RoomState { media: Some(MediaMode::Sfu), ..base.clone() }),
    ];
    for c in &ok {
        let token = sign_admin(&f.invite, c).unwrap();
        let verified = verify_admin(&token, &f.invite.host_public, room).unwrap();
        assert_eq!(verified, *c);
    }
    for action in [AdminAction::WaitingRoom, AdminAction::Chat, AdminAction::Whiteboard, AdminAction::Media] {
        let token = sign_admin(&f.invite, &command(action, base.clone())).unwrap();
        assert!(verify_admin(&token, &f.invite.host_public, room).is_err(), "{action:?}");
    }
    let token = sign_admin(&f.invite, &command(AdminAction::Lock, base)).unwrap();
    let unknown = tamper(&token, |p| p["action"] = "promote".into());
    assert!(verify_admin(&unknown, &f.invite.host_public, room).is_err());
}

#[test]
fn rotation_renews_like_a_removal_without_target() {
    let f = fixture();
    let room = &f.invite.room_id;
    let secret = random_secret();
    let rotate = AdminCommand {
        state: RoomState { version: 1, ..state() },
        room: room.clone(),
        action: AdminAction::Rotate,
        target: None,
        access_token: Some(random_secret()),
        secret_hash: Some(secret_hash(&secret)),
    };
    let verified = verify_admin(&sign_admin(&f.invite, &rotate).unwrap(), &f.invite.host_public, room).unwrap();
    assert_eq!(verified, rotate);
    let with_target = AdminCommand { target: Some(f.alice.id.clone()), ..rotate.clone() };
    assert!(verify_admin(&sign_admin(&f.invite, &with_target).unwrap(), &f.invite.host_public, room).is_err());
    let without_token = AdminCommand { access_token: None, ..rotate.clone() };
    assert!(verify_admin(&sign_admin(&f.invite, &without_token).unwrap(), &f.invite.host_public, room).is_err());
    let without_hash = AdminCommand { secret_hash: None, ..rotate };
    assert!(verify_admin(&sign_admin(&f.invite, &without_hash).unwrap(), &f.invite.host_public, room).is_err());
}

#[test]
fn chat_deletions_come_only_from_the_host() {
    let f = fixture();
    let room = &f.invite.room_id;
    let message = uuid::Uuid::new_v4().to_string();
    let token = sign_chat_deletion(&f.invite, &f.alice.id, &message).unwrap();
    let deletion = verify_chat_deletion(&token, &f.invite.host_public, room).unwrap();
    assert_eq!(deletion, ChatDeletion { peer: f.alice.id.clone(), message: message.clone() });
    assert!(verify_chat_deletion(&token, &f.invite.host_public, &uuid::Uuid::new_v4().to_string()).is_err());
    let (other, _) = create_host_keys();
    assert!(verify_chat_deletion(&token, &other, room).is_err());
    // A guest's key, or an admin token, never deletes.
    let claims = jws::decode_unverified(&token).unwrap();
    let by_guest = sign(claims, Purpose::ChatDelete, 45, SignKey::Ecdsa(&f.alice.private_key), now_s()).unwrap();
    assert!(verify_chat_deletion(&by_guest, &f.invite.host_public, room).is_err());
    let bad = sign_chat_deletion(&f.invite, "not-a-uuid", &message).unwrap();
    assert!(verify_chat_deletion(&bad, &f.invite.host_public, room).is_err());
    assert!(verify_chat_deletion(&f.certificate, &f.invite.host_public, room).is_err());
}

#[test]
fn mute_requests_are_bound_to_room_recipient_and_time() {
    let f = fixture();
    let room = &f.invite.room_id;
    let one = MuteTarget::One { peer: f.alice.id.clone(), session: f.alice.session.clone() };
    let token = sign_mute(&f.invite, &one).unwrap();
    let request =
        verify_mute(&token, &f.invite.host_public, room, &f.alice.id, &f.alice.session).unwrap();
    assert_eq!(request.scope, MuteScope::One);
    assert!(request.expires_at - request.issued_at <= 15_000);
    assert!(matches!(
        verify_mute(&token, &f.invite.host_public, room, &f.bob.id, &f.bob.session),
        Err(Error::MuteRecipient)
    ));
    assert!(verify_mute(&token, &f.invite.host_public, room, &f.alice.id, &f.bob.session).is_err());
    let all = sign_mute(&f.invite, &MuteTarget::All).unwrap();
    assert_eq!(
        verify_mute(&all, &f.invite.host_public, room, &f.bob.id, &f.bob.session).unwrap().scope,
        MuteScope::All
    );
    // "all" with a peer field, or "one" without, is malformed.
    let host = f.invite.host_private.as_ref().unwrap().signing_key().unwrap();
    let mut claims = jws::decode_unverified(&all).unwrap();
    claims.insert("peer".into(), f.bob.id.clone().into());
    let mixed = sign(claims, Purpose::Mute, 15, SignKey::Ecdsa(&host), now_s()).unwrap();
    assert!(verify_mute(&mixed, &f.invite.host_public, room, &f.bob.id, &f.bob.session).is_err());
    // Expired after 15 seconds (plus the 3 s tolerance).
    let claims = jws::decode_unverified(&token).unwrap();
    let old = sign(claims, Purpose::Mute, 15, SignKey::Ecdsa(&host), now_s() - 30).unwrap();
    assert!(verify_mute(&old, &f.invite.host_public, room, &f.alice.id, &f.alice.session).is_err());
    // A longer lifetime than 15 s is refused.
    let claims = jws::decode_unverified(&token).unwrap();
    let long = sign(claims, Purpose::Mute, 45, SignKey::Ecdsa(&host), now_s()).unwrap();
    assert!(verify_mute(&long, &f.invite.host_public, room, &f.alice.id, &f.alice.session).is_err());
    // Guests cannot sign mute requests.
    let claims = jws::decode_unverified(&all).unwrap();
    let by_guest = sign(claims, Purpose::Mute, 15, SignKey::Ecdsa(&f.bob.private_key), now_s()).unwrap();
    assert!(verify_mute(&by_guest, &f.invite.host_public, room, &f.alice.id, &f.alice.session).is_err());
}

#[test]
fn ice_servers_allow_only_stun_and_turn_with_credentials() {
    use serde_json::json;
    let ok = check_ice_servers(&json!([
        { "urls": "stun:stun.example.org:3478" },
        { "urls": ["turn:turn.example.org:3478?transport=udp", "turns:turn.example.org:5349"],
          "username": "1700000000:peer", "credential": "c2VjcmV0" },
    ]))
    .unwrap();
    assert_eq!(ok.len(), 2);
    assert!(!ok[0].is_turn() && ok[1].is_turn());
    assert_eq!(ok[1].username, "1700000000:peer");
    assert!(check_ice_servers(&json!([])).unwrap().is_empty());
    for bad in [
        json!([{ "urls": "turn:turn.example.org" }]),
        json!([{ "urls": "turn:turn.example.org", "username": "u", "credential": "" }]),
        json!([{ "urls": "stun:stun.example.org", "username": "u" }]),
        json!([{ "urls": ["stun:a.example.org", "turn:b.example.org"], "username": "u", "credential": "c" }]),
        json!([{ "urls": "http://relay.example.org" }]),
        json!([{ "urls": "stun:" }]),
        json!([{ "urls": "stun:a.example.org b" }]),
        json!([{ "urls": [] }]),
        json!([{ "urls": [["stun:a.example.org"]] }]),
        json!({ "urls": "stun:a.example.org" }),
    ] {
        assert!(check_ice_servers(&bad).is_err(), "{bad}");
    }
}

#[test]
fn possession_proof_binds_key_connection_and_identity() {
    let f = fixture();
    let room = &f.invite.room_id;
    let challenge = random_secret();
    let proof = sign_possession(&f.alice, room, &challenge).unwrap();
    let key = verify_possession(&proof, room, &f.alice.id, &f.alice.session, &challenge).unwrap();
    assert!(key.same_key(&f.alice.public_key));
    // Another connection's challenge, another participant, session or room: rejected.
    assert!(verify_possession(&proof, room, &f.alice.id, &f.alice.session, &random_secret()).is_err());
    assert!(verify_possession(&proof, room, &f.bob.id, &f.alice.session, &challenge).is_err());
    assert!(verify_possession(&proof, room, &f.alice.id, &f.bob.session, &challenge).is_err());
    assert!(verify_possession(&proof, &uuid::Uuid::new_v4().to_string(), &f.alice.id, &f.alice.session, &challenge).is_err());
    // The key named in the payload must have signed it.
    let swapped = tamper(&proof, |p| p["key"] = serde_json::to_value(&f.bob.public_key).unwrap());
    assert!(verify_possession(&swapped, room, &f.alice.id, &f.alice.session, &challenge).is_err());
    // A renewal proof is no possession proof.
    let renewal = sign_renewal(&f.alice, room).unwrap();
    assert!(verify_possession(&renewal, room, &f.alice.id, &f.alice.session, &challenge).is_err());
    let p = jws::decode_unverified(&proof).unwrap();
    assert_eq!(p["aud"], "vidconfer-v1:VC-POSSESSION");
    assert_eq!(p["exp"].as_i64().unwrap() - p["iat"].as_i64().unwrap(), 45);
}

#[test]
fn clean_name_matches_typescript() {
    assert_eq!(clean_name("  Anna\u{0007} ", "Teilnehmer"), "Anna");
    assert_eq!(clean_name("\u{0000}\u{001f}", "Teilnehmer"), "Teilnehmer");
    assert_eq!(clean_name(&"x".repeat(80), "Teilnehmer").len(), 60);
}

#[test]
fn room_state_copies_are_host_signed_and_stay_verifiable_later() {
    let f = fixture();
    let room = &f.invite.room_id;
    let state = RoomState { version: 2, waiting_room: Some(true), whiteboard: Some(WhiteboardMode::Off), ..state() };
    let now = now_s();
    let token = sign_room_state_at(&f.invite, &state, now - 3600).unwrap();
    // Stored for an hour: still the host's signature, checked at its own time.
    assert_eq!(verify_room_state_at(&token, &f.invite.host_public, room, now).unwrap(), state);
    assert!(verify_room_state_at(&token, &f.invite.host_public, &uuid::Uuid::new_v4().to_string(), now).is_err());
    // Older than a day, or from the future: refused.
    assert!(verify_room_state_at(&token, &f.invite.host_public, room, now + 86_400).is_err());
    assert!(verify_room_state_at(&token, &f.invite.host_public, room, now - 7200).is_err());
    // An admin command is no room state, and another host key does not count.
    let command = AdminCommand { state: state.clone(), room: room.clone(), action: AdminAction::Lock, target: None, access_token: None, secret_hash: None };
    assert!(verify_room_state(&sign_admin(&f.invite, &command).unwrap(), &f.invite.host_public, room).is_err());
    let (other, _) = create_host_keys();
    assert!(verify_room_state(&sign_room_state(&f.invite, &state).unwrap(), &other, room).is_err());
}

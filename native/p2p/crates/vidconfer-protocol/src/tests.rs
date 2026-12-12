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
fn clean_name_matches_typescript() {
    assert_eq!(clean_name("  Anna\u{0007} ", "Teilnehmer"), "Anna");
    assert_eq!(clean_name("\u{0000}\u{001f}", "Teilnehmer"), "Teilnehmer");
    assert_eq!(clean_name(&"x".repeat(80), "Teilnehmer").len(), 60);
}

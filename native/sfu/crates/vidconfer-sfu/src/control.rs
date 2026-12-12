//! Control protocol between the Node app and the SFU: message parsing and validation, offer
//! validation and the bearer check. Everything here is pure and unit tested; the socket side
//! lives in `server.rs`.

use serde_json::{Map, Value};

/// Largest control message the SFU acts on. Larger messages are refused (the session they
/// name, if any, is closed with `rejected`); the WebSocket itself accepts up to
/// `server::MAX_WS_FRAME` so that one oversize message does not kill the control connection.
pub const MAX_MESSAGE: usize = 256 * 1024;
/// Most m-lines a client may offer: audio, camera (simulcast) and up to two screen shares.
pub const MAX_OFFER_MEDIA: usize = 4;

/// Why a session ended, as reported to Node in `{"type":"closed"}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseReason {
    Left,
    Kicked,
    RoomClosed,
    Replaced,
    RoomFull,
    ServerFull,
    Rejected,
    Failed,
    IngressLimit,
    ControlClosed,
}

impl CloseReason {
    pub fn as_str(self) -> &'static str {
        match self {
            CloseReason::Left => "left",
            CloseReason::Kicked => "kicked",
            CloseReason::RoomClosed => "room-closed",
            CloseReason::Replaced => "replaced",
            CloseReason::RoomFull => "room-full",
            CloseReason::ServerFull => "server-full",
            CloseReason::Rejected => "rejected",
            CloseReason::Failed => "failed",
            CloseReason::IngressLimit => "ingress-limit",
            CloseReason::ControlClosed => "control-closed",
        }
    }
}

/// A message from Node. Ids are validated; `room` and `peer` are lower-cased UUIDs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeMsg {
    Join {
        session: String,
        room: String,
        peer: String,
        sdp: String,
        max_room_size: Option<usize>,
    },
    Answer {
        session: String,
        sdp: String,
    },
    Layer {
        session: String,
        publisher: String,
        rid: &'static str,
    },
    Leave {
        session: String,
    },
    Kick {
        room: String,
        peer: String,
    },
    CloseRoom {
        room: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MsgError {
    /// Not a control message at all (no JSON object, no or unknown type). Counts towards the
    /// garbage limit of the control connection.
    Garbage(&'static str),
    /// A `join` or `answer` with invalid content that names a valid session: that session is
    /// closed with `rejected`.
    RejectSession { session: String, why: &'static str },
    /// A known message with invalid content that cannot or need not close a session: ignored.
    Ignore(&'static str),
}

/// Session id chosen by Node: 1..64 chars of `[A-Za-z0-9_-]`.
pub fn valid_sid(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Parses a UUID in the canonical 8-4-4-4-12 hex form (any case) and returns it lower-cased.
pub fn parse_uuid(s: &str) -> Option<String> {
    let b = s.as_bytes();
    if b.len() != 36 {
        return None;
    }
    for (i, &c) in b.iter().enumerate() {
        let ok = match i {
            8 | 13 | 18 | 23 => c == b'-',
            _ => c.is_ascii_hexdigit(),
        };
        if !ok {
            return None;
        }
    }
    Some(s.to_ascii_lowercase())
}

fn str_field<'a>(m: &'a Map<String, Value>, k: &str) -> Option<&'a str> {
    m.get(k).and_then(Value::as_str)
}

fn uuid_field(m: &Map<String, Value>, k: &str) -> Option<String> {
    str_field(m, k).and_then(parse_uuid)
}

fn sdp_field(m: &Map<String, Value>) -> Option<String> {
    str_field(m, "sdp")
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
}

pub fn parse(text: &str) -> Result<NodeMsg, MsgError> {
    use MsgError::{Garbage, Ignore};

    let v: Value = serde_json::from_str(text).map_err(|_| Garbage("not json"))?;
    let Value::Object(m) = v else {
        return Err(Garbage("not an object"));
    };
    let typ = str_field(&m, "type").ok_or(Garbage("no type"))?;
    let session = str_field(&m, "session")
        .filter(|s| valid_sid(s))
        .map(str::to_owned);
    let reject = |why: &'static str| match &session {
        Some(s) => MsgError::RejectSession {
            session: s.clone(),
            why,
        },
        None => Ignore(why),
    };

    if text.len() > MAX_MESSAGE {
        return Err(match typ {
            "join" | "answer" => reject("oversize message"),
            _ => Ignore("oversize message"),
        });
    }

    match typ {
        "join" => {
            let session = session.clone().ok_or(Ignore("invalid session"))?;
            let room = uuid_field(&m, "room").ok_or_else(|| reject("invalid room"))?;
            let peer = uuid_field(&m, "peer").ok_or_else(|| reject("invalid peer"))?;
            let sdp = sdp_field(&m).ok_or_else(|| reject("invalid sdp"))?;
            let max_room_size = match m.get("maxRoomSize") {
                None | Some(Value::Null) => None,
                Some(v) => Some(
                    v.as_u64()
                        .filter(|n| *n >= 1)
                        .map(|n| usize::try_from(n).unwrap_or(usize::MAX))
                        .ok_or_else(|| reject("invalid maxRoomSize"))?,
                ),
            };
            Ok(NodeMsg::Join {
                session,
                room,
                peer,
                sdp,
                max_room_size,
            })
        }
        "answer" => {
            let session = session.clone().ok_or(Ignore("invalid session"))?;
            let sdp = sdp_field(&m).ok_or_else(|| reject("invalid sdp"))?;
            Ok(NodeMsg::Answer { session, sdp })
        }
        "layer" => {
            let session = session.ok_or(Ignore("invalid session"))?;
            let publisher = uuid_field(&m, "publisher").ok_or(Ignore("invalid publisher"))?;
            let rid = match str_field(&m, "rid") {
                Some("l") => "l",
                Some("h") => "h",
                _ => return Err(Ignore("invalid rid")),
            };
            Ok(NodeMsg::Layer {
                session,
                publisher,
                rid,
            })
        }
        "leave" => {
            let session = session.ok_or(Ignore("invalid session"))?;
            Ok(NodeMsg::Leave { session })
        }
        "kick" => {
            let room = uuid_field(&m, "room").ok_or(Ignore("invalid room"))?;
            let peer = uuid_field(&m, "peer").ok_or(Ignore("invalid peer"))?;
            Ok(NodeMsg::Kick { room, peer })
        }
        "close-room" => {
            let room = uuid_field(&m, "room").ok_or(Ignore("invalid room"))?;
            Ok(NodeMsg::CloseRoom { room })
        }
        _ => Err(Garbage("unknown type")),
    }
}

/// Checks a client's initial offer before str0m sees it: 1..=4 m-lines, only audio/video (no
/// data channel), each sendonly from the client, short unique mids (they become part of the
/// msid towards subscribers).
pub fn validate_offer(sdp: &str) -> Result<(), &'static str> {
    let mut sections = 0usize;
    // Per open m-section: (sendonly seen, other direction seen, mid seen).
    let mut cur: Option<(bool, bool, bool)> = None;
    let mut mids: Vec<&str> = vec![];

    let close = |cur: Option<(bool, bool, bool)>| -> Result<(), &'static str> {
        match cur {
            None => Ok(()),
            Some((_, true, _)) => Err("m-line is not sendonly"),
            Some((false, _, _)) => Err("m-line is not sendonly"),
            Some((_, _, false)) => Err("m-line without mid"),
            Some(_) => Ok(()),
        }
    };

    for line in sdp.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(rest) = line.strip_prefix("m=") {
            close(cur.take())?;
            sections += 1;
            if sections > MAX_OFFER_MEDIA {
                return Err("too many m-lines");
            }
            match rest.split(' ').next() {
                Some("audio") | Some("video") => {}
                _ => return Err("only audio and video m-lines are allowed"),
            }
            cur = Some((false, false, false));
            continue;
        }
        let Some(c) = cur.as_mut() else {
            // Session level. A direction here is only a default; every m-line must carry an
            // explicit `a=sendonly`, which overrides it.
            continue;
        };
        match line {
            "a=sendonly" => c.0 = true,
            "a=sendrecv" | "a=recvonly" | "a=inactive" => c.1 = true,
            _ => {
                if let Some(mid) = line.strip_prefix("a=mid:") {
                    let ok = (1..=16).contains(&mid.len())
                        && mid
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
                    if !ok || c.2 || mids.contains(&mid) {
                        return Err("invalid mid");
                    }
                    mids.push(mid);
                    c.2 = true;
                }
            }
        }
    }
    close(cur)?;
    if sections == 0 {
        return Err("no m-lines");
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Auth {
    Ok,
    /// No or malformed `Authorization: Bearer` header (401).
    Missing,
    /// Wrong secret (403).
    Wrong,
}

/// Checks an `Authorization` header value against the control secret in constant time
/// (with respect to the secret's content).
pub fn check_bearer(header: Option<&str>, secret: &str) -> Auth {
    let Some(h) = header else {
        return Auth::Missing;
    };
    let h = h.trim();
    let Some((scheme, token)) = h.split_once(' ') else {
        return Auth::Missing;
    };
    if !scheme.eq_ignore_ascii_case("bearer") {
        return Auth::Missing;
    }
    if ct_eq(token.trim().as_bytes(), secret.as_bytes()) {
        Auth::Ok
    } else {
        Auth::Wrong
    }
}

/// Constant-time equality: the running time depends only on the length of `expected`.
pub fn ct_eq(given: &[u8], expected: &[u8]) -> bool {
    let mut diff = u8::from(given.len() != expected.len());
    for (i, e) in expected.iter().enumerate() {
        let g = given.get(i).copied().unwrap_or(0);
        diff |= g ^ e;
    }
    std::hint::black_box(diff) == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ROOM: &str = "0F8FAD5B-D9CB-469F-A165-70867728950E";
    const PEER: &str = "7c9e6679-7425-40de-944b-e07fc1f90ae7";

    fn join(extra: Value) -> String {
        let mut v = json!({
            "type": "join", "session": "s-1_A", "room": ROOM, "peer": PEER, "sdp": "v=0\r\n",
        });
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        v.to_string()
    }

    #[test]
    fn parses_valid_messages() {
        assert_eq!(
            parse(&join(json!({ "maxRoomSize": 8 }))),
            Ok(NodeMsg::Join {
                session: "s-1_A".into(),
                room: ROOM.to_ascii_lowercase(),
                peer: PEER.into(),
                sdp: "v=0\r\n".into(),
                max_room_size: Some(8),
            })
        );
        assert!(matches!(
            parse(&join(json!({}))),
            Ok(NodeMsg::Join {
                max_room_size: None,
                ..
            })
        ));
        assert_eq!(
            parse(r#"{"type":"answer","session":"a","sdp":"v=0"}"#),
            Ok(NodeMsg::Answer {
                session: "a".into(),
                sdp: "v=0".into()
            })
        );
        assert_eq!(
            parse(&json!({"type":"layer","session":"a","publisher":PEER,"rid":"h"}).to_string()),
            Ok(NodeMsg::Layer {
                session: "a".into(),
                publisher: PEER.into(),
                rid: "h"
            })
        );
        assert_eq!(
            parse(r#"{"type":"leave","session":"x"}"#),
            Ok(NodeMsg::Leave {
                session: "x".into()
            })
        );
        assert_eq!(
            parse(&json!({"type":"kick","room":ROOM,"peer":PEER}).to_string()),
            Ok(NodeMsg::Kick {
                room: ROOM.to_ascii_lowercase(),
                peer: PEER.into()
            })
        );
        assert_eq!(
            parse(&json!({"type":"close-room","room":ROOM}).to_string()),
            Ok(NodeMsg::CloseRoom {
                room: ROOM.to_ascii_lowercase()
            })
        );
    }

    #[test]
    fn rejects_malformed_messages() {
        use MsgError::*;
        assert_eq!(parse("not json"), Err(Garbage("not json")));
        assert_eq!(parse("[1,2]"), Err(Garbage("not an object")));
        assert_eq!(parse(r#"{"session":"a"}"#), Err(Garbage("no type")));
        assert_eq!(parse(r#"{"type":7}"#), Err(Garbage("no type")));
        assert_eq!(parse(r#"{"type":"hello"}"#), Err(Garbage("unknown type")));

        // Bad session ids: cannot be attributed to a session, so ignored.
        for sid in [
            json!(""),
            json!("a b"),
            json!("ä"),
            json!(5),
            json!("x".repeat(65)),
        ] {
            assert_eq!(
                parse(&join(json!({ "session": sid }))),
                Err(Ignore("invalid session"))
            );
        }
        assert!(valid_sid(&"x".repeat(64)));

        // Join with a valid session but bad fields: that session is rejected.
        let rej = |why| {
            Err(RejectSession {
                session: "s-1_A".into(),
                why,
            })
        };
        assert_eq!(parse(&join(json!({ "room": "demo" }))), rej("invalid room"));
        assert_eq!(parse(&join(json!({ "room": 1 }))), rej("invalid room"));
        assert_eq!(
            parse(&join(json!({ "peer": "7c9e6679742540de944be07fc1f90ae7" }))),
            rej("invalid peer")
        );
        assert_eq!(
            parse(&join(
                json!({ "peer": "7c9e6679-7425-40de-944b-e07fc1f90ae" })
            )),
            rej("invalid peer")
        );
        assert_eq!(
            parse(&join(
                json!({ "peer": "7c9e6679-7425-40de-944b-e07fc1f90aeg" })
            )),
            rej("invalid peer")
        );
        assert_eq!(parse(&join(json!({ "sdp": 3 }))), rej("invalid sdp"));
        assert_eq!(parse(&join(json!({ "sdp": " " }))), rej("invalid sdp"));
        for bad in [json!(0), json!(-1), json!(2.5), json!("8")] {
            assert_eq!(
                parse(&join(json!({ "maxRoomSize": bad }))),
                rej("invalid maxRoomSize")
            );
        }
        let big = join(json!({ "sdp": "v".repeat(MAX_MESSAGE) }));
        assert_eq!(parse(&big), rej("oversize message"));

        assert_eq!(
            parse(r#"{"type":"answer","session":"a","sdp":null}"#),
            Err(RejectSession {
                session: "a".into(),
                why: "invalid sdp"
            })
        );
        assert_eq!(
            parse(&json!({"type":"layer","session":"a","publisher":PEER,"rid":"m"}).to_string()),
            Err(Ignore("invalid rid"))
        );
        assert_eq!(
            parse(r#"{"type":"layer","session":"a","publisher":"p1","rid":"h"}"#),
            Err(Ignore("invalid publisher"))
        );
        assert_eq!(
            parse(r#"{"type":"kick","room":"r","peer":"p"}"#),
            Err(Ignore("invalid room"))
        );
        assert_eq!(
            parse(&json!({"type":"kick","room":ROOM}).to_string()),
            Err(Ignore("invalid peer"))
        );
        assert_eq!(
            parse(r#"{"type":"close-room","room":null}"#),
            Err(Ignore("invalid room"))
        );
        assert_eq!(
            parse(r#"{"type":"leave","session":["a"]}"#),
            Err(Ignore("invalid session"))
        );
    }

    fn section(kind: &str, mid: &str, dir: &str) -> String {
        format!("m={kind} 9 UDP/TLS/RTP/SAVPF 96\r\nc=IN IP4 0.0.0.0\r\na=mid:{mid}\r\na={dir}\r\n")
    }

    fn offer(sections: &[String]) -> String {
        format!(
            "v=0\r\no=- 1 2 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\na=group:BUNDLE 0\r\n{}",
            sections.concat()
        )
    }

    #[test]
    fn validates_offers() {
        let a = section("audio", "0", "sendonly");
        let v = section("video", "1", "sendonly");
        let s1 = section("video", "2", "sendonly");
        let s2 = section("video", "3", "sendonly");
        assert_eq!(validate_offer(&offer(std::slice::from_ref(&a))), Ok(()));
        assert_eq!(
            validate_offer(&offer(&[a.clone(), v.clone(), s1.clone(), s2.clone()])),
            Ok(())
        );
        assert_eq!(
            validate_offer(&offer(&[
                a.clone(),
                v.clone(),
                s1.clone(),
                s2,
                section("video", "4", "sendonly")
            ])),
            Err("too many m-lines")
        );
        assert_eq!(validate_offer(&offer(&[])), Err("no m-lines"));
        let data = "m=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\na=mid:5\r\n".to_string();
        assert_eq!(
            validate_offer(&offer(&[a.clone(), data])),
            Err("only audio and video m-lines are allowed")
        );
        assert_eq!(
            validate_offer(&offer(&[section("audio", "0", "sendrecv")])),
            Err("m-line is not sendonly")
        );
        assert_eq!(
            validate_offer(&offer(&[section("video", "0", "recvonly")])),
            Err("m-line is not sendonly")
        );
        let no_dir = "m=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=mid:0\r\n".to_string();
        assert_eq!(
            validate_offer(&offer(&[no_dir])),
            Err("m-line is not sendonly")
        );
        assert_eq!(
            validate_offer(&offer(&[a.clone(), section("video", "0", "sendonly")])),
            Err("invalid mid")
        );
        assert_eq!(
            validate_offer(&offer(&[section("video", "a.b", "sendonly")])),
            Err("invalid mid")
        );
        let no_mid = "m=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=sendonly\r\n".to_string();
        assert_eq!(validate_offer(&offer(&[no_mid])), Err("m-line without mid"));
        // A session-level default direction is overridden by the explicit m-line direction.
        let session_dir = offer(&[a]).replace("t=0 0\r\n", "t=0 0\r\na=sendrecv\r\n");
        assert_eq!(validate_offer(&session_dir), Ok(()));
    }

    #[test]
    fn bearer_check() {
        let secret = "0123456789abcdef0123456789abcdef";
        assert_eq!(check_bearer(None, secret), Auth::Missing);
        assert_eq!(check_bearer(Some(""), secret), Auth::Missing);
        assert_eq!(check_bearer(Some(secret), secret), Auth::Missing);
        assert_eq!(
            check_bearer(Some(&format!("Basic {secret}")), secret),
            Auth::Missing
        );
        assert_eq!(
            check_bearer(Some(&format!("Bearer {secret}")), secret),
            Auth::Ok
        );
        assert_eq!(
            check_bearer(Some(&format!("bearer  {secret} ")), secret),
            Auth::Ok
        );
        assert_eq!(
            check_bearer(Some(&format!("Bearer {secret}x")), secret),
            Auth::Wrong
        );
        assert_eq!(check_bearer(Some("Bearer 0123"), secret), Auth::Wrong);
        assert_eq!(
            check_bearer(Some("Bearer 0123456789abcdef0123456789abcdeF"), secret),
            Auth::Wrong
        );
        assert!(ct_eq(b"", b""));
        assert!(!ct_eq(b"a", b""));
        assert!(!ct_eq(b"", b"a"));
        assert!(!ct_eq(b"ab\0", b"ab"));
    }
}

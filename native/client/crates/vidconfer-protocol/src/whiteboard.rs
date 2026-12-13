//! Port of `packages/protocol/whiteboard.ts` plus the host-signed clear of crypto.ts
//! (`signWhiteboardClear`, `verifyWhiteboardClear`).
//!
//! The shared whiteboard travels only over the authenticated, DTLS-encrypted
//! `vidconfer-control` data channels; the server never sees a stroke. The author of a live
//! stroke is always the peer of the channel it arrives on, never a field of the message.
//!
//! The parsers accept exactly what the TypeScript parsers accept (checked by
//! `interop/crosscheck.ts`): a plain object with exactly the expected keys, UUIDs, palette
//! indices, integer board coordinates. JSON numbers like `5.0` are integers in JavaScript and
//! therefore accepted here as well.

use serde::Serialize;
use serde_json::{Map, Value};

use crate::js::{is_uuid, utf16_len};
use crate::jws::{self, Purpose, SignKey, VerifyKey};
use crate::{Error, Invite, PublicJwk, Result, Role, WhiteboardMode, MESSAGE_SECONDS};

/// Coordinates are integers from 0 to `WHITEBOARD_SCALE` on both axes of a 16:9 board, so a
/// stroke looks the same at every resolution.
pub const WHITEBOARD_SCALE: u16 = 10_000;
pub const WHITEBOARD_ASPECT: f64 = 16.0 / 9.0;
/// Messages carry the index into these fixed lists, never a free colour or width:
/// (RGB, name).
pub const WHITEBOARD_COLORS: [(u32, &str); 5] = [
    (0x1f2933, "Schwarz"),
    (0xd32f2f, "Rot"),
    (0x1e63d6, "Blau"),
    (0x2e7d32, "Grün"),
    (0xe67e00, "Orange"),
];
/// Line widths in board units, relative to the board width: (width, name).
pub const WHITEBOARD_WIDTHS: [(u16, &str); 2] = [(25, "Dünn"), (80, "Dick")];
/// A stroke is sent incrementally in parts of at most `MAX_PART_POINTS` points. Longer strokes
/// continue as a new stroke. The whole board is capped; strokes beyond the cap are neither
/// drawn nor accepted.
pub const MAX_PART_POINTS: usize = 64;
pub const MAX_STROKE_POINTS: usize = 1000;
pub const MAX_BOARD_STROKES: usize = 1500;
pub const MAX_BOARD_POINTS: usize = 40_000;
/// A sender flushes about every 80 ms while drawing (12.5 messages per second). Receivers
/// allow twice its own limit per sender, because delivery delays vary. (messages, window ms)
pub const WHITEBOARD_SEND_RATE: (usize, i64) = (150, 10_000);
pub const WHITEBOARD_RECEIVE_RATE: (usize, i64) = (300, 10_000);
/// Snapshot requests per requesting participant; a snapshot can be a few hundred kilobytes.
pub const WHITEBOARD_SYNC_RATE: (usize, i64) = (3, 60_000);
/// A snapshot is split into data channel messages well below the 100 000 character limit of
/// a control message. With the board cap it needs about ten parts.
pub const SNAPSHOT_PART_CHARS: usize = 60_000;
pub const MAX_SNAPSHOT_PARTS: usize = 32;
/// IDs of recent host clears a snapshot passes on, so replays of them are ignored.
pub const MAX_CLEARED: usize = 16;

/// `StrokePart` (`wb-stroke`): a part of a stroke while it is drawn. `points` is the flat
/// list x0, y0, x1, y1, … in board coordinates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StrokePart {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub id: String,
    pub part: u32,
    pub color: u8,
    pub width: u8,
    pub points: Vec<u16>,
}

impl StrokePart {
    pub fn new(id: String, part: u32, color: u8, width: u8, points: Vec<u16>) -> Self {
        StrokePart { kind: "wb-stroke", id, part, color, width, points }
    }
}

/// `SnapshotStroke`: a stroke of a snapshot; the author is the sender's word.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SnapshotStroke {
    pub author: String,
    pub id: String,
    pub color: u8,
    pub width: u8,
    pub points: Vec<u16>,
}

/// `SnapshotPart` (`wb-snapshot`): a part of a snapshot someone asked for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SnapshotPart {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub request: String,
    pub part: u32,
    pub done: bool,
    pub strokes: Vec<SnapshotStroke>,
    pub cleared: Vec<String>,
}

/// `OwnStroke`: one of the sender's own strokes. The author is the channel's peer; `next` is
/// the next live part of a stroke still being drawn, else 0.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OwnStroke {
    pub id: String,
    pub color: u8,
    pub width: u8,
    pub points: Vec<u16>,
    pub next: u32,
}

/// `OwnPart` (`wb-own`): a part of the list of the sender's own strokes, handed over when a
/// data channel opens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OwnPart {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub part: u32,
    pub done: bool,
    pub strokes: Vec<OwnStroke>,
    pub cleared: Vec<String>,
}

/// A plain object with exactly the given keys (sorted). Extra fields, for example a claimed
/// author, name or role, make a message invalid.
fn shaped<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Map<String, Value>> {
    let m = value.as_object()?;
    let mut present: Vec<&str> = m.keys().map(String::as_str).collect();
    present.sort_unstable();
    (present == keys).then_some(m)
}

fn id(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::String(s)) if is_uuid(s) => Some(s.clone()),
        _ => None,
    }
}

/// `typeof v === 'number' && Number.isInteger(v)`: the integer value, if it is one.
fn integer(value: &Value) -> Option<f64> {
    let Value::Number(n) = value else { return None };
    if let Some(i) = n.as_i64() {
        return Some(i as f64);
    }
    if let Some(u) = n.as_u64() {
        return Some(u as f64);
    }
    n.as_f64().filter(|f| f.is_finite() && f.fract() == 0.0)
}

/// `isIndex(value, length)`: an integer from 0 to `length - 1`.
fn index(value: Option<&Value>, length: usize) -> Option<u32> {
    let v = integer(value?)?;
    (v >= 0.0 && v < length as f64).then_some(v as u32)
}

pub fn is_color(value: Option<&Value>) -> bool {
    index(value, WHITEBOARD_COLORS.len()).is_some()
}

pub fn is_width(value: Option<&Value>) -> bool {
    index(value, WHITEBOARD_WIDTHS.len()).is_some()
}

/// `isPoints(value, max)`: a flat list x0, y0, x1, y1, … of 1 to `max` points with integer
/// board coordinates.
pub fn parse_points(value: Option<&Value>, max: usize) -> Option<Vec<u16>> {
    let items = value?.as_array()?;
    if items.len() < 2 || items.len() > 2 * max || items.len() % 2 != 0 {
        return None;
    }
    items
        .iter()
        .map(|v| integer(v).filter(|f| *f >= 0.0 && *f <= WHITEBOARD_SCALE as f64).map(|f| f as u16))
        .collect()
}

/// `parseStrokePart(value)`.
pub fn parse_stroke_part(value: &Value) -> Option<StrokePart> {
    let m = shaped(value, &["color", "id", "part", "points", "type", "width"])?;
    if m.get("type")?.as_str()? != "wb-stroke" {
        return None;
    }
    let id = id(m.get("id"))?;
    // Every part adds at least one point, so a stroke never has more parts than points.
    let part = index(m.get("part"), MAX_STROKE_POINTS)?;
    let color = index(m.get("color"), WHITEBOARD_COLORS.len())? as u8;
    let width = index(m.get("width"), WHITEBOARD_WIDTHS.len())? as u8;
    let points = parse_points(m.get("points"), MAX_PART_POINTS)?;
    Some(StrokePart::new(id, part, color, width, points))
}

/// `parseStrokeRemoval(value)`: the id of one of the sender's strokes.
pub fn parse_stroke_removal(value: &Value) -> Option<String> {
    let m = shaped(value, &["id", "type"])?;
    (m.get("type")?.as_str()? == "wb-remove").then(|| id(m.get("id"))).flatten()
}

/// `parseSyncRequest(value)`: the id of a snapshot request.
pub fn parse_sync_request(value: &Value) -> Option<String> {
    let m = shaped(value, &["id", "type"])?;
    (m.get("type")?.as_str()? == "wb-sync").then(|| id(m.get("id"))).flatten()
}

/// `parseWhiteboardClear(value)`: the host-signed token, not yet verified.
pub fn parse_whiteboard_clear(value: &Value) -> Option<String> {
    let m = shaped(value, &["token", "type"])?;
    if m.get("type")?.as_str()? != "wb-clear" {
        return None;
    }
    match m.get("token") {
        Some(Value::String(token)) if utf16_len(token) < 8000 => Some(token.clone()),
        _ => None,
    }
}

fn parse_snapshot_stroke(value: &Value) -> Option<SnapshotStroke> {
    let m = shaped(value, &["author", "color", "id", "points", "width"])?;
    Some(SnapshotStroke {
        author: id(m.get("author"))?,
        id: id(m.get("id"))?,
        color: index(m.get("color"), WHITEBOARD_COLORS.len())? as u8,
        width: index(m.get("width"), WHITEBOARD_WIDTHS.len())? as u8,
        points: parse_points(m.get("points"), MAX_STROKE_POINTS)?,
    })
}

fn parse_own_stroke(value: &Value) -> Option<OwnStroke> {
    let m = shaped(value, &["color", "id", "next", "points", "width"])?;
    Some(OwnStroke {
        id: id(m.get("id"))?,
        color: index(m.get("color"), WHITEBOARD_COLORS.len())? as u8,
        width: index(m.get("width"), WHITEBOARD_WIDTHS.len())? as u8,
        points: parse_points(m.get("points"), MAX_STROKE_POINTS)?,
        next: index(m.get("next"), MAX_STROKE_POINTS)?,
    })
}

/// The envelope shared by snapshots and own-stroke lists: (part, done, strokes, cleared).
/// One malformed stroke invalidates the whole part.
fn parse_parts<T>(
    m: &Map<String, Value>,
    kind: &str,
    stroke: impl Fn(&Value) -> Option<T>,
) -> Option<(u32, bool, Vec<T>, Vec<String>)> {
    if m.get("type")?.as_str()? != kind {
        return None;
    }
    let part = index(m.get("part"), MAX_SNAPSHOT_PARTS)?;
    let Some(Value::Bool(done)) = m.get("done") else { return None };
    let strokes = m.get("strokes")?.as_array().filter(|s| s.len() <= MAX_BOARD_STROKES)?;
    let cleared = m.get("cleared")?.as_array().filter(|c| c.len() <= MAX_CLEARED)?;
    let cleared: Vec<String> = cleared.iter().map(|c| id(Some(c))).collect::<Option<_>>()?;
    let strokes: Vec<T> = strokes.iter().map(stroke).collect::<Option<_>>()?;
    Some((part, *done, strokes, cleared))
}

/// `parseSnapshotPart(value)`: a part of a snapshot someone asked for.
pub fn parse_snapshot_part(value: &Value) -> Option<SnapshotPart> {
    let m = shaped(value, &["cleared", "done", "part", "request", "strokes", "type"])?;
    let (part, done, strokes, cleared) = parse_parts(m, "wb-snapshot", parse_snapshot_stroke)?;
    let request = id(m.get("request"))?;
    Some(SnapshotPart { kind: "wb-snapshot", request, part, done, strokes, cleared })
}

/// `parseOwnPart(value)`: a part of the list of the sender's own strokes.
pub fn parse_own_part(value: &Value) -> Option<OwnPart> {
    let m = shaped(value, &["cleared", "done", "part", "strokes", "type"])?;
    let (part, done, strokes, cleared) = parse_parts(m, "wb-own", parse_own_stroke)?;
    Some(OwnPart { kind: "wb-own", part, done, strokes, cleared })
}

/// `JSON.stringify(value).length` for the ASCII-only values of this module.
fn json_len<T: Serialize>(value: &T) -> usize {
    serde_json::to_string(value).map(|s| utf16_len(&s)).unwrap_or(usize::MAX)
}

/// `groupStrokes(strokes, cleared)`: groups strokes so that each group fits into one message.
fn group_strokes<T: Serialize + Clone>(strokes: &[T], cleared: &[String]) -> Vec<Vec<T>> {
    let mut groups: Vec<Vec<T>> = vec![Vec::new()];
    let room = SNAPSHOT_PART_CHARS as i64 - 200 - json_len(&cleared) as i64;
    let mut size = 0i64;
    for stroke in strokes {
        let length = json_len(stroke) as i64 + 1;
        if !groups.last().unwrap().is_empty() && size + length > room {
            if groups.len() >= MAX_SNAPSHOT_PARTS {
                break;
            }
            groups.push(Vec::new());
            size = 0;
        }
        groups.last_mut().unwrap().push(stroke.clone());
        size += length;
    }
    groups
}

fn last_cleared(cleared: &[String]) -> Vec<String> {
    cleared[cleared.len().saturating_sub(MAX_CLEARED)..].to_vec()
}

/// `snapshotParts(strokes, cleared, request)`: splits the strokes of a board into snapshot
/// parts that each fit into one message.
pub fn snapshot_parts(strokes: &[SnapshotStroke], cleared: &[String], request: &str) -> Vec<SnapshotPart> {
    let groups = group_strokes(strokes, cleared);
    let count = groups.len();
    groups
        .into_iter()
        .enumerate()
        .map(|(part, group)| SnapshotPart {
            kind: "wb-snapshot",
            request: request.to_owned(),
            part: part as u32,
            done: part == count - 1,
            strokes: group,
            cleared: if part == 0 { last_cleared(cleared) } else { Vec::new() },
        })
        .collect()
}

/// `ownParts(strokes, cleared)`.
pub fn own_parts(strokes: &[OwnStroke], cleared: &[String]) -> Vec<OwnPart> {
    let groups = group_strokes(strokes, cleared);
    let count = groups.len();
    groups
        .into_iter()
        .enumerate()
        .map(|(part, group)| OwnPart {
            kind: "wb-own",
            part: part as u32,
            done: part == count - 1,
            strokes: group,
            cleared: if part == 0 { last_cleared(cleared) } else { Vec::new() },
        })
        .collect()
}

/// `mayDraw(mode, role)`.
pub fn may_draw(mode: WhiteboardMode, role: Role) -> bool {
    mode == WhiteboardMode::All || (mode == WhiteboardMode::Host && role == Role::Host)
}

/// `mayShareBoard(mode, role)`: a snapshot attributes strokes to their authors on the
/// sender's word. Receivers take it from the host in every mode, from a guest only while
/// everybody may draw anyway.
pub fn may_share_board(mode: WhiteboardMode, role: Role) -> bool {
    role == Role::Host || mode == WhiteboardMode::All
}

/// A verified host-signed clear: its own random id (`jti`) and the signing time in ms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhiteboardClear {
    pub id: String,
    pub issued_at: i64,
}

/// `signWhiteboardClear(invite)` (host side).
pub fn sign_whiteboard_clear(invite: &Invite) -> Result<String> {
    sign_whiteboard_clear_at(invite, crate::now_s())
}

pub fn sign_whiteboard_clear_at(invite: &Invite, now: i64) -> Result<String> {
    let host = invite.host_private.as_ref().ok_or(Error::MissingHostAuthority)?.signing_key()?;
    let mut payload = Map::new();
    payload.insert("room".into(), invite.room_id.clone().into());
    jws::sign(payload, Purpose::WhiteboardClear, MESSAGE_SECONDS, SignKey::Ecdsa(&host), now)
}

/// `verifyWhiteboardClear(token, hostPublic, room)`: receivers accept only the host's
/// signature and apply each clear once, identified by the token's own random id (`jti`), so
/// a relayed or replayed copy never wipes strokes drawn after it.
pub fn verify_whiteboard_clear(token: &str, host_public: &PublicJwk, room: &str) -> Result<WhiteboardClear> {
    verify_whiteboard_clear_at(token, host_public, room, crate::now_s())
}

pub fn verify_whiteboard_clear_at(
    token: &str,
    host_public: &PublicJwk,
    room: &str,
    now: i64,
) -> Result<WhiteboardClear> {
    let key = host_public.verifying_key().map_err(|_| Error::WhiteboardClear)?;
    let p = jws::verify(token, VerifyKey::Ecdsa(&key), Purpose::WhiteboardClear, MESSAGE_SECONDS, None, now)?;
    let jti = id(p.get("jti"));
    match jti {
        Some(jti) if crate::js::str_eq(p.get("room"), room) => {
            // Signing time in milliseconds; verify() has checked it against this clock.
            let iat = crate::js::number(p.get("iat")).unwrap_or_default();
            Ok(WhiteboardClear { id: jti, issued_at: (iat * 1000.0) as i64 })
        }
        _ => Err(Error::WhiteboardClear),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn uuid() -> String {
        uuid::Uuid::new_v4().to_string()
    }

    fn stroke(points: Value) -> Value {
        json!({ "type": "wb-stroke", "id": uuid(), "part": 0, "color": 1, "width": 0, "points": points })
    }

    fn snapshot_stroke(points: Vec<u16>) -> SnapshotStroke {
        SnapshotStroke { author: uuid(), id: uuid(), color: 2, width: 1, points }
    }

    fn with(value: &Value, key: &str, field: Value) -> Value {
        let mut v = value.clone();
        v[key] = field;
        v
    }

    fn without(value: &Value, key: &str) -> Value {
        let mut v = value.clone();
        v.as_object_mut().unwrap().remove(key);
        v
    }

    #[test]
    fn strokes_have_a_strict_shape_palette_colours_fixed_widths_and_bounded_coordinates() {
        let valid = stroke(json!([0, 0, 10_000, 10_000]));
        let parsed = parse_stroke_part(&valid).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), valid);
        let longest = stroke(Value::Array((0..2 * MAX_PART_POINTS).map(|i| json!(i)).collect()));
        assert_eq!(parse_stroke_part(&longest).unwrap().points.len(), 2 * MAX_PART_POINTS);
        assert_eq!(parse_stroke_part(&with(&valid, "part", json!(999))).unwrap().part, 999);
        // JavaScript numbers: 5.0 and 1e3 are integers.
        assert_eq!(parse_stroke_part(&with(&valid, "points", json!([5.0, 1e3]))).unwrap().points, vec![5, 1000]);
        for i in 0..WHITEBOARD_COLORS.len() {
            assert!(parse_stroke_part(&with(&valid, "color", json!(i))).is_some());
        }
        for i in 0..WHITEBOARD_WIDTHS.len() {
            assert!(parse_stroke_part(&with(&valid, "width", json!(i))).is_some());
        }
        let too_many = stroke(Value::Array((0..2 * MAX_PART_POINTS + 2).map(|_| json!(5)).collect()));
        let bad = [
            ("author", with(&valid, "author", json!(uuid()))),
            ("from", with(&valid, "from", json!(uuid()))),
            ("role", with(&valid, "role", json!("host"))),
            ("missing part", without(&valid, "part")),
            ("other type", with(&valid, "type", json!("wb-remove"))),
            ("id not a UUID", with(&valid, "id", json!("strich-1"))),
            ("id in array", with(&valid, "id", json!([valid["id"]]))),
            ("negative part", with(&valid, "part", json!(-1))),
            ("fractional part", with(&valid, "part", json!(0.5))),
            ("too many parts", with(&valid, "part", json!(MAX_STROKE_POINTS))),
            ("part as text", with(&valid, "part", json!("0"))),
            ("free colour", with(&valid, "color", json!("#ff00ff"))),
            ("colour out of range", with(&valid, "color", json!(WHITEBOARD_COLORS.len()))),
            ("negative colour", with(&valid, "color", json!(-1))),
            ("free width", with(&valid, "width", json!(200))),
            ("width out of range", with(&valid, "width", json!(WHITEBOARD_WIDTHS.len()))),
            ("no points", with(&valid, "points", json!([]))),
            ("odd coordinates", with(&valid, "points", json!([1, 2, 3]))),
            ("too many points", too_many),
            ("negative coordinate", with(&valid, "points", json!([-1, 5]))),
            ("coordinate too large", with(&valid, "points", json!([5, 10_001]))),
            ("fractional coordinate", with(&valid, "points", json!([0.5, 5]))),
            ("coordinate as text", with(&valid, "points", json!(["5", 5]))),
            ("nested points", with(&valid, "points", json!([[5, 5]]))),
            ("points not a list", with(&valid, "points", json!({ "0": 5, "1": 5 }))),
            ("null coordinate", with(&valid, "points", json!([null, 5]))),
        ];
        for (label, value) in bad {
            assert!(parse_stroke_part(&value).is_none(), "{label}");
        }
        for value in [json!(null), json!("wb-stroke"), json!([valid]), json!(42)] {
            assert!(parse_stroke_part(&value).is_none());
        }
    }

    #[test]
    fn removals_snapshot_requests_and_clears_have_strict_shapes() {
        let id = uuid();
        assert_eq!(parse_stroke_removal(&json!({ "type": "wb-remove", "id": id })), Some(id.clone()));
        assert_eq!(parse_stroke_removal(&json!({ "type": "wb-remove", "id": id, "author": id })), None);
        assert_eq!(parse_stroke_removal(&json!({ "type": "wb-remove", "id": "alle" })), None);
        assert_eq!(parse_stroke_removal(&json!({ "type": "wb-sync", "id": id })), None);
        assert_eq!(parse_sync_request(&json!({ "type": "wb-sync", "id": id })), Some(id.clone()));
        assert_eq!(parse_sync_request(&json!({ "type": "wb-sync", "id": id, "since": 0 })), None);
        assert_eq!(parse_sync_request(&json!({ "type": "wb-sync" })), None);
        assert_eq!(parse_whiteboard_clear(&json!({ "type": "wb-clear", "token": "a.b.c" })), Some("a.b.c".into()));
        assert_eq!(parse_whiteboard_clear(&json!({ "type": "wb-clear", "token": "x".repeat(8000) })), None);
        assert!(parse_whiteboard_clear(&json!({ "type": "wb-clear", "token": "x".repeat(7999) })).is_some());
        assert_eq!(parse_whiteboard_clear(&json!({ "type": "wb-clear", "token": 1 })), None);
        assert_eq!(parse_whiteboard_clear(&json!({ "type": "wb-clear", "token": "a", "role": "host" })), None);
    }

    #[test]
    fn snapshot_parts_are_validated_like_live_strokes() {
        let request = uuid();
        let strokes = vec![snapshot_stroke(vec![1, 2, 3, 4]), snapshot_stroke(vec![5, 5])];
        let valid = json!({
            "type": "wb-snapshot", "request": request, "part": 0, "done": true,
            "strokes": strokes, "cleared": [uuid()],
        });
        assert_eq!(serde_json::to_value(parse_snapshot_part(&valid).unwrap()).unwrap(), valid);
        let long = snapshot_stroke(vec![7; 2 * MAX_STROKE_POINTS]);
        assert!(parse_snapshot_part(&with(&valid, "strokes", json!([long]))).is_some());
        let one = |f: &dyn Fn(&mut Value)| {
            let mut s = serde_json::to_value(snapshot_stroke(vec![1, 2, 3, 4])).unwrap();
            f(&mut s);
            json!([s])
        };
        let bad = [
            ("extra field", with(&valid, "from", json!(uuid()))),
            ("request not a UUID", with(&valid, "request", json!("eins"))),
            ("part too high", with(&valid, "part", json!(MAX_SNAPSHOT_PARTS))),
            ("negative part", with(&valid, "part", json!(-1))),
            ("done as text", with(&valid, "done", json!("ja"))),
            ("strokes not a list", with(&valid, "strokes", json!({}))),
            (
                "too many strokes",
                with(&valid, "strokes", json!((0..=MAX_BOARD_STROKES).map(|_| snapshot_stroke(vec![1, 2])).collect::<Vec<_>>())),
            ),
            ("stroke too long", with(&valid, "strokes", json!([snapshot_stroke(vec![7; 2 * MAX_STROKE_POINTS + 2])]))),
            ("stroke without author", with(&valid, "strokes", one(&|s| { s.as_object_mut().unwrap().remove("author"); }))),
            ("stroke with author name", with(&valid, "strokes", one(&|s| s["name"] = json!("Gastgeber")))),
            ("stroke with free colour", with(&valid, "strokes", one(&|s| s["color"] = json!("#000")))),
            ("stroke with free width", with(&valid, "strokes", one(&|s| s["width"] = json!(3)))),
            ("stroke off the board", with(&valid, "strokes", json!([snapshot_stroke(vec![1, 10_001])]))),
            ("cleared not UUIDs", with(&valid, "cleared", json!(["alles"]))),
            ("too many cleared", with(&valid, "cleared", json!((0..=MAX_CLEARED).map(|_| uuid()).collect::<Vec<_>>()))),
        ];
        for (label, value) in bad {
            assert!(parse_snapshot_part(&value).is_none(), "{label}");
        }
    }

    #[test]
    fn a_full_board_fits_into_bounded_snapshot_parts_that_each_fit_into_one_message() {
        // The worst case: every coordinate has five digits, the board is at its point cap.
        let strokes: Vec<SnapshotStroke> = (0..MAX_BOARD_POINTS / MAX_STROKE_POINTS)
            .map(|_| snapshot_stroke(vec![WHITEBOARD_SCALE; 2 * MAX_STROKE_POINTS]))
            .collect();
        let cleared: Vec<String> = (0..40).map(|_| uuid()).collect();
        let request = uuid();
        let parts = snapshot_parts(&strokes, &cleared, &request);
        assert!(parts.len() > 1 && parts.len() <= MAX_SNAPSHOT_PARTS, "{}", parts.len());
        for (index, part) in parts.iter().enumerate() {
            let text = serde_json::to_string(part).unwrap();
            assert!(text.len() <= SNAPSHOT_PART_CHARS, "{}", text.len());
            assert_eq!(parse_snapshot_part(&serde_json::from_str(&text).unwrap()).as_ref(), Some(part));
            assert_eq!(part.part as usize, index);
            assert_eq!(part.done, index == parts.len() - 1);
            assert_eq!(part.cleared.len(), if index == 0 { MAX_CLEARED } else { 0 });
        }
        assert_eq!(part_strokes(&parts), strokes);
        let many: Vec<SnapshotStroke> = (0..MAX_BOARD_STROKES).map(|_| snapshot_stroke(vec![1, 2, 3, 4])).collect();
        let small = snapshot_parts(&many, &[], &request);
        assert!(small.len() <= MAX_SNAPSHOT_PARTS);
        assert_eq!(part_strokes(&small).len(), MAX_BOARD_STROKES);
        let empty = snapshot_parts(&[], &[], &request);
        assert_eq!(
            serde_json::to_value(&empty).unwrap(),
            json!([{ "type": "wb-snapshot", "request": request, "part": 0, "done": true, "strokes": [], "cleared": [] }])
        );
    }

    fn part_strokes(parts: &[SnapshotPart]) -> Vec<SnapshotStroke> {
        parts.iter().flat_map(|p| p.strokes.clone()).collect()
    }

    #[test]
    fn drawing_rights_per_mode_snapshot_trust_and_rate_headroom() {
        use WhiteboardMode::*;
        let draw: Vec<(bool, bool)> = [All, Host, Off].iter().map(|m| (may_draw(*m, Role::Host), may_draw(*m, Role::Guest))).collect();
        assert_eq!(draw, vec![(true, true), (true, false), (false, false)]);
        let share: Vec<(bool, bool)> =
            [All, Host, Off].iter().map(|m| (may_share_board(*m, Role::Host), may_share_board(*m, Role::Guest))).collect();
        assert_eq!(share, vec![(true, true), (true, false), (true, false)]);
        assert_eq!(WHITEBOARD_RECEIVE_RATE.1, WHITEBOARD_SEND_RATE.1);
        assert!(WHITEBOARD_RECEIVE_RATE.0 >= 2 * WHITEBOARD_SEND_RATE.0);
        // A sender flushing every 80 ms stays within its own limit.
        assert!(WHITEBOARD_SEND_RATE.1 / 80 <= WHITEBOARD_SEND_RATE.0 as i64);
    }

    #[test]
    fn own_stroke_lists_name_no_author_and_are_validated_like_snapshots() {
        let own = json!({ "id": uuid(), "color": 0, "width": 1, "points": [1, 2, 3, 4], "next": 0 });
        let valid = json!({
            "type": "wb-own", "part": 0, "done": true,
            "strokes": [own, with(&with(&own, "id", json!(uuid())), "next", json!(3))],
            "cleared": [uuid()],
        });
        assert_eq!(serde_json::to_value(parse_own_part(&valid).unwrap()).unwrap(), valid);
        let bad = [
            ("author in list", with(&valid, "author", json!(uuid()))),
            ("author in stroke", with(&valid, "strokes", json!([with(&own, "author", json!(uuid()))]))),
            ("request field", with(&valid, "request", json!(uuid()))),
            ("other type", with(&valid, "type", json!("wb-snapshot"))),
            ("negative next", with(&valid, "strokes", json!([with(&own, "next", json!(-1))]))),
            ("next too high", with(&valid, "strokes", json!([with(&own, "next", json!(MAX_STROKE_POINTS))]))),
            ("fractional next", with(&valid, "strokes", json!([with(&own, "next", json!(1.5))]))),
            ("missing next", with(&valid, "strokes", json!([without(&own, "next")]))),
            ("stroke too long", with(&valid, "strokes", json!([with(&own, "points", json!(vec![1; 2 * MAX_STROKE_POINTS + 2]))]))),
            ("free colour", with(&valid, "strokes", json!([with(&own, "color", json!("#000"))]))),
            ("too many cleared", with(&valid, "cleared", json!((0..=MAX_CLEARED).map(|_| uuid()).collect::<Vec<_>>()))),
            ("part too high", with(&valid, "part", json!(MAX_SNAPSHOT_PARTS))),
        ];
        for (label, value) in bad {
            assert!(parse_own_part(&value).is_none(), "{label}");
        }
        let strokes: Vec<OwnStroke> = (0..MAX_BOARD_POINTS / MAX_STROKE_POINTS)
            .map(|_| OwnStroke { id: uuid(), color: 0, width: 1, points: vec![WHITEBOARD_SCALE; 2 * MAX_STROKE_POINTS], next: 0 })
            .collect();
        let parts = own_parts(&strokes, &[]);
        assert!(parts.len() > 1 && parts.len() <= MAX_SNAPSHOT_PARTS);
        for part in &parts {
            let text = serde_json::to_string(part).unwrap();
            assert!(text.len() <= SNAPSHOT_PART_CHARS);
            assert_eq!(parse_own_part(&serde_json::from_str(&text).unwrap()).as_ref(), Some(part));
        }
        assert_eq!(parts.iter().flat_map(|p| p.strokes.clone()).collect::<Vec<_>>(), strokes);
    }

    fn invite() -> Invite {
        let (public, private) = crate::create_host_keys();
        Invite {
            room_id: uuid(),
            secret: crate::random_secret(),
            access_token: crate::random_secret(),
            host_public: public,
            host_token: Some(crate::random_secret()),
            host_private: Some(private),
        }
    }

    #[test]
    fn a_clear_verifies_only_with_the_host_key_for_this_room_and_this_purpose() {
        let invite = invite();
        let token = sign_whiteboard_clear(&invite).unwrap();
        let clear = verify_whiteboard_clear(&token, &invite.host_public, &invite.room_id).unwrap();
        assert!(is_uuid(&clear.id));
        assert!((clear.issued_at - crate::now_ms()).abs() < 5000);
        let other = sign_whiteboard_clear(&invite).unwrap();
        assert_ne!(verify_whiteboard_clear(&other, &invite.host_public, &invite.room_id).unwrap().id, clear.id);
        let mut foreign = super::tests::invite();
        foreign.room_id = invite.room_id.clone();
        let forged = sign_whiteboard_clear(&foreign).unwrap();
        assert!(verify_whiteboard_clear(&forged, &invite.host_public, &invite.room_id).is_err());
        let mut elsewhere = invite.clone();
        elsewhere.room_id = uuid();
        let other_room = sign_whiteboard_clear(&elsewhere).unwrap();
        assert!(verify_whiteboard_clear(&other_room, &invite.host_public, &invite.room_id).is_err());
        let deletion = crate::sign_chat_deletion(&invite, &uuid(), &uuid()).unwrap();
        assert!(verify_whiteboard_clear(&deletion, &invite.host_public, &invite.room_id).is_err());
        let old = sign_whiteboard_clear_at(&invite, crate::now_s() - 60).unwrap();
        assert!(verify_whiteboard_clear(&old, &invite.host_public, &invite.room_id).is_err());
        let mut guest = invite.clone();
        guest.host_private = None;
        assert!(sign_whiteboard_clear(&guest).is_err());
    }
}

//! The whiteboard rules of SECURITY.md, mirrored from tests/conference-whiteboard.test.ts.

use super::*;
use vidconfer_protocol::whiteboard::sign_whiteboard_clear_at;
use vidconfer_protocol::{create_host_keys, now_ms, now_s, random_secret};

fn uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}

#[derive(Default)]
struct FakeMesh {
    open: Vec<(String, Role)>,
    known: HashSet<String>,
    revoked: HashSet<String>,
    /// (recipient, message) of `send_to`.
    sent: Vec<(String, Value)>,
    /// (message, except) of `broadcast`.
    broadcasts: Vec<(Value, Option<String>)>,
    unreachable: HashSet<String>,
}

impl FakeMesh {
    fn with(peers: &[(&str, Role)]) -> Self {
        let mut mesh = FakeMesh::default();
        for (peer, role) in peers {
            mesh.open.push((peer.to_string(), *role));
            mesh.known.insert(peer.to_string());
        }
        mesh
    }
    fn sent_to(&self, peer: &str, kind: &str) -> Vec<Value> {
        self.sent.iter().filter(|(p, m)| p == peer && m["type"] == kind).map(|(_, m)| m.clone()).collect()
    }
    /// (recipient, message) of every snapshot request.
    fn syncs(&self) -> Vec<(String, Value)> {
        self.sent.iter().filter(|(_, m)| m["type"] == "wb-sync").cloned().collect()
    }
    fn broadcast_of(&self, kind: &str) -> Vec<Value> {
        self.broadcasts.iter().filter(|(m, _)| m["type"] == kind).map(|(m, _)| m.clone()).collect()
    }
}

impl Mesh for FakeMesh {
    fn open_peers(&self) -> Vec<(String, Role)> {
        self.open.iter().filter(|(p, _)| !self.revoked.contains(p)).cloned().collect()
    }
    fn is_known(&self, peer: &str) -> bool {
        self.known.contains(peer)
    }
    fn is_revoked(&self, peer: &str) -> bool {
        self.revoked.contains(peer)
    }
    fn send_to(&mut self, peer: &str, message: &Value) -> bool {
        if self.unreachable.contains(peer) || !self.open.iter().any(|(p, _)| p == peer) {
            return false;
        }
        self.sent.push((peer.to_owned(), message.clone()));
        true
    }
    fn broadcast(&mut self, message: &Value, except: Option<&str>) -> usize {
        self.broadcasts.push((message.clone(), except.map(str::to_owned)));
        self.open.iter().filter(|(p, _)| Some(p.as_str()) != except).count()
    }
}

fn ctx(now: i64, mode: WhiteboardMode, role: Role) -> Ctx {
    Ctx { now, mode, role, admitted: true, stopped: false, joined: true }
}

fn host_invite() -> Invite {
    let (public, private) = create_host_keys();
    Invite {
        room_id: uuid(),
        secret: random_secret(),
        access_token: random_secret(),
        host_public: public,
        host_token: Some(random_secret()),
        host_private: Some(private),
    }
}

fn board_for(invite: &Invite) -> (Whiteboard, String) {
    let me = uuid();
    (Whiteboard::new(&me, &invite.room_id, invite.host_public.clone()), me)
}

fn part(id: &str, part: u32, color: u8, width: u8, points: Value) -> Value {
    json!({ "type": "wb-stroke", "id": id, "part": part, "color": color, "width": width, "points": points })
}

const ALL: WhiteboardMode = WhiteboardMode::All;

#[test]
fn the_board_enforces_stroke_and_board_caps_and_remembers_removed_strokes() {
    let mut board = Board::default();
    let a = uuid();
    assert!(!board.start(&a, &uuid(), 0, 0, &[], 1), "a stroke needs a point");
    let long = uuid();
    assert!(board.start(&a, &long, 0, 0, &vec![5; 2 * MAX_STROKE_POINTS + 20], 1));
    assert_eq!(board.points(), MAX_STROKE_POINTS);
    assert_eq!(board.append(&stroke_key(&a, &long), &[1, 1]), 0, "a stroke holds at most 1000 points");
    for _ in 1..MAX_BOARD_POINTS / MAX_STROKE_POINTS {
        assert!(board.start(&a, &uuid(), 1, 1, &vec![7; 2 * MAX_STROKE_POINTS], 1));
    }
    assert!(board.full());
    assert!(!board.start(&a, &uuid(), 0, 0, &[1, 1], 1), "nothing beyond the point cap");
    // Many small strokes reach the stroke cap.
    let mut small = Board::default();
    for _ in 0..MAX_BOARD_STROKES {
        assert!(small.start(&a, &uuid(), 0, 0, &[1, 1], 1));
    }
    assert!(small.full() && !small.start(&a, &uuid(), 0, 0, &[1, 1], 1));
    // A removed stroke stays removed, live or from a snapshot.
    let mut board = Board::default();
    let id = uuid();
    assert!(board.start(&a, &id, 0, 0, &[1, 1], 1));
    assert!(board.remove(&stroke_key(&a, &id)));
    assert!(!board.start(&a, &id, 0, 0, &[1, 1], 1));
    let snapshot = SnapshotStroke { author: a.clone(), id: id.clone(), color: 0, width: 0, points: vec![2, 2] };
    assert_eq!(board.merge(&[snapshot]), 0);
    // Parts continue only the sender's stroke, in order, with the same colour and width.
    let id = uuid();
    let p = |n: u32, color: u8| StrokePart::new(id.clone(), n, color, 1, vec![n as u16, 3]);
    assert!(!board.apply_part(&a, &p(1, 2)), "no continuation before the start");
    assert!(board.apply_part(&a, &p(0, 2)));
    assert!(!board.apply_part(&a, &p(2, 2)), "no gaps");
    assert!(!board.apply_part(&a, &p(1, 3)), "same colour");
    assert!(!board.apply_part(&uuid(), &p(1, 2)), "only the author continues");
    assert!(board.apply_part(&a, &p(1, 2)));
    assert_eq!(board.get(&stroke_key(&a, &id)).unwrap().points, vec![0, 3, 1, 3]);
    // Strokes of removed participants disappear and stay away.
    assert!(board.remove_authors(&HashSet::from([a.clone()])));
    assert_eq!(board.count(&a), 0);
    assert!(!board.apply_part(&a, &p(0, 2)));
}

#[test]
fn receivers_take_the_author_from_the_channel_and_enforce_the_host_signed_mode() {
    let invite = host_invite();
    let (mut board, _) = board_for(&invite);
    let (host, guest, other) = (uuid(), uuid(), uuid());
    let mut mesh = FakeMesh::with(&[(&host, Role::Host), (&guest, Role::Guest), (&other, Role::Guest)]);
    let id = uuid();
    board.receive(&ctx(1000, ALL, Role::Guest), &mut mesh, &guest, Role::Guest, &part(&id, 0, 1, 0, json!([10, 20, 30, 40])));
    let stroke = board.board().get(&stroke_key(&guest, &id)).unwrap();
    assert_eq!((stroke.author.as_str(), stroke.points.len()), (guest.as_str(), 4));
    // A claimed author makes the message invalid.
    let mut forged = part(&uuid(), 0, 1, 0, json!([1, 1]));
    forged["author"] = json!(host);
    board.receive(&ctx(1000, ALL, Role::Guest), &mut mesh, &guest, Role::Guest, &forged);
    assert_eq!(board.board().strokes().len(), 1);
    // Removing works only on the sender's own strokes.
    board.receive(&ctx(1000, ALL, Role::Guest), &mut mesh, &other, Role::Guest, &json!({ "type": "wb-remove", "id": id }));
    assert_eq!(board.board().strokes().len(), 1);
    board.receive(&ctx(1000, ALL, Role::Guest), &mut mesh, &guest, Role::Guest, &json!({ "type": "wb-remove", "id": id }));
    assert_eq!(board.board().strokes().len(), 0);
    // "Nur Gastgeber": strokes of guests are ignored, the host's are taken.
    let host_mode = ctx(2000, WhiteboardMode::Host, Role::Guest);
    board.receive(&host_mode, &mut mesh, &guest, Role::Guest, &part(&uuid(), 0, 0, 0, json!([1, 2])));
    assert_eq!(board.board().strokes().len(), 0);
    board.receive(&host_mode, &mut mesh, &host, Role::Host, &part(&uuid(), 0, 0, 0, json!([1, 2])));
    assert_eq!(board.board().count(&host), 1);
    // "Aus": nobody.
    let off = ctx(3000, WhiteboardMode::Off, Role::Guest);
    board.receive(&off, &mut mesh, &host, Role::Host, &part(&uuid(), 0, 0, 0, json!([1, 2])));
    assert_eq!(board.board().count(&host), 1);
    // Removed participants: nothing is taken, and their strokes go.
    mesh.revoked.insert(guest.clone());
    board.receive(&ctx(4000, ALL, Role::Guest), &mut mesh, &guest, Role::Guest, &part(&uuid(), 0, 0, 0, json!([1, 2])));
    assert_eq!(board.board().count(&guest), 0);
    board.remove_authors(&HashSet::from([host.clone()]));
    assert!(board.board().strokes().is_empty());
}

#[test]
fn malformed_oversized_and_out_of_order_strokes_are_dropped() {
    let invite = host_invite();
    let (mut board, _) = board_for(&invite);
    let guest = uuid();
    let mut mesh = FakeMesh::with(&[(&guest, Role::Guest)]);
    let c = ctx(1000, ALL, Role::Guest);
    let id = uuid();
    for bad in [
        part(&id, 0, 5, 0, json!([1, 2])),
        part(&id, 0, 0, 2, json!([1, 2])),
        part(&id, 0, 0, 0, json!([1, 10_001])),
        part(&id, 0, 0, 0, json!([1, 2, 3])),
        part(&id, 0, 0, 0, json!(vec![1; 2 * MAX_PART_POINTS + 2])),
        part("strich", 0, 0, 0, json!([1, 2])),
    ] {
        board.receive(&c, &mut mesh, &guest, Role::Guest, &bad);
    }
    assert!(board.board().strokes().is_empty());
    board.receive(&c, &mut mesh, &guest, Role::Guest, &part(&id, 1, 0, 0, json!([1, 2])));
    assert!(board.board().strokes().is_empty(), "a continuation without start");
    board.receive(&c, &mut mesh, &guest, Role::Guest, &part(&id, 0, 0, 0, json!([1, 2])));
    board.receive(&c, &mut mesh, &guest, Role::Guest, &part(&id, 2, 0, 0, json!([3, 4])));
    board.receive(&c, &mut mesh, &guest, Role::Guest, &part(&id, 1, 1, 0, json!([3, 4])));
    board.receive(&c, &mut mesh, &guest, Role::Guest, &part(&id, 1, 0, 0, json!([5, 6])));
    assert_eq!(board.board().get(&stroke_key(&guest, &id)).unwrap().points, vec![1, 2, 5, 6]);
}

#[test]
fn receivers_limit_each_sender_with_headroom_for_a_regular_sender() {
    let invite = host_invite();
    let (mut board, _) = board_for(&invite);
    let (a, b) = (uuid(), uuid());
    let mut mesh = FakeMesh::with(&[(&a, Role::Guest), (&b, Role::Guest)]);
    for i in 0..wb::WHITEBOARD_RECEIVE_RATE.0 + 5 {
        board.receive(&ctx(1000 + i as i64, ALL, Role::Guest), &mut mesh, &a, Role::Guest, &part(&uuid(), 0, 0, 0, json!([1, 1])));
    }
    assert_eq!(board.board().count(&a), wb::WHITEBOARD_RECEIVE_RATE.0);
    board.receive(&ctx(2000, ALL, Role::Guest), &mut mesh, &b, Role::Guest, &part(&uuid(), 0, 0, 0, json!([1, 1])));
    assert_eq!(board.board().count(&b), 1, "the limit is per sender");
    board.receive(&ctx(11_001, ALL, Role::Guest), &mut mesh, &a, Role::Guest, &part(&uuid(), 0, 0, 0, json!([1, 1])));
    assert_eq!(board.board().count(&a), wb::WHITEBOARD_RECEIVE_RATE.0 + 1);
}

#[test]
fn drawing_sends_compact_incremental_parts_within_the_own_limit() {
    let invite = host_invite();
    let (mut board, me) = board_for(&invite);
    let peer = uuid();
    let mut mesh = FakeMesh::with(&[(&peer, Role::Host)]);
    let t = 1000;
    let c = |now| ctx(now, ALL, Role::Guest);
    assert!(board.begin_stroke(&c(t), &mut mesh, 2, 1, 1000.4, 2000.6));
    assert!(mesh.broadcasts.is_empty(), "the first points wait for the flush");
    assert_eq!(board.next_deadline(), Some(t + FLUSH_MS));
    board.extend_stroke(&c(t + 5), &mut mesh, 1003.0, 2002.0);
    assert_eq!(board.board().strokes()[0].points, vec![1000, 2001], "tiny movements are skipped");
    for i in 1..=100 {
        board.extend_stroke(&c(t + 10), &mut mesh, 1000.0 + 10.0 * i as f64, 2001.0);
    }
    board.tick(&c(t + FLUSH_MS), &mut mesh);
    let parts = mesh.broadcast_of("wb-stroke");
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0]["part"], 0);
    assert_eq!(parts[0]["points"].as_array().unwrap().len(), 2 * MAX_PART_POINTS);
    assert_eq!(parts[1]["part"], 1);
    assert_eq!(parts[1]["points"].as_array().unwrap().len(), 2 * 37);
    assert!(parts.iter().all(|p| p["color"] == 2 && p["width"] == 1 && wb::parse_stroke_part(p).is_some()));
    board.extend_stroke(&c(t + 100), &mut mesh, 9000.0, 9000.0);
    board.end_stroke(&c(t + 110), &mut mesh);
    let parts = mesh.broadcast_of("wb-stroke");
    assert_eq!((parts.len(), &parts[2]["part"], &parts[2]["points"]), (3, &json!(2), &json!([9000, 9000])));
    // Coordinates are clamped to the board.
    assert!(board.begin_stroke(&c(t + 200), &mut mesh, 0, 0, -5.0, 20_000.0));
    board.end_stroke(&c(t + 200), &mut mesh);
    assert_eq!(mesh.broadcast_of("wb-stroke").last().unwrap()["points"], json!([0, 10_000]));
    assert_eq!(board.board().count(&me), 2);

    // The own limit: 150 messages in 10 s, the rest waits in order; the outbox is bounded.
    let (mut board, _) = board_for(&invite);
    let mut mesh = FakeMesh::with(&[(&peer, Role::Host)]);
    for i in 0..800 {
        assert!(board.begin_stroke(&c(t), &mut mesh, 0, 0, i as f64, 1.0));
        board.end_stroke(&c(t), &mut mesh);
    }
    assert_eq!(mesh.broadcasts.len(), wb::WHITEBOARD_SEND_RATE.0);
    assert_eq!(board.next_deadline(), Some(t + 200));
    board.tick(&c(t + 200), &mut mesh);
    assert_eq!(mesh.broadcasts.len(), wb::WHITEBOARD_SEND_RATE.0, "still within the window");
    board.tick(&c(t + 10_000), &mut mesh);
    assert_eq!(mesh.broadcasts.len(), 2 * wb::WHITEBOARD_SEND_RATE.0);
    for k in 0..10 {
        board.tick(&c(t + 10_000 * (k + 2)), &mut mesh);
    }
    assert_eq!(mesh.broadcasts.len(), wb::WHITEBOARD_SEND_RATE.0 + MAX_OUTBOX, "the outbox holds at most 600");
    let sent: Vec<u16> = mesh.broadcasts.iter().map(|(m, _)| m["points"][0].as_u64().unwrap() as u16).collect();
    assert!(sent.windows(2).all(|w| w[0] < w[1]), "in order");
}

#[test]
fn undo_and_eraser_touch_only_own_strokes() {
    let invite = host_invite();
    let (mut board, me) = board_for(&invite);
    let other = uuid();
    let mut mesh = FakeMesh::with(&[(&other, Role::Guest)]);
    let c = ctx(1000, ALL, Role::Guest);
    let theirs = uuid();
    board.receive(&c, &mut mesh, &other, Role::Guest, &part(&theirs, 0, 0, 0, json!([5000, 5000, 6000, 5000])));
    assert!(board.begin_stroke(&c, &mut mesh, 1, 0, 1000.0, 1000.0));
    board.extend_stroke(&c, &mut mesh, 2000.0, 1000.0);
    board.end_stroke(&c, &mut mesh);
    assert!(board.begin_stroke(&c, &mut mesh, 1, 0, 1000.0, 3000.0));
    board.end_stroke(&c, &mut mesh);
    assert!(!board.erase_at(&c, &mut mesh, 5500.0, 5000.0), "the eraser ignores strokes of others");
    assert!(board.erase_at(&c, &mut mesh, 1500.0, 1050.0));
    assert_eq!(board.board().count(&me), 1);
    assert!(board.undo(&c, &mut mesh));
    assert!(!board.undo(&c, &mut mesh));
    assert_eq!(board.board().count(&me), 0);
    assert_eq!(board.board().count(&other), 1);
    let removals = mesh.broadcast_of("wb-remove");
    assert_eq!(removals.len(), 2);
    assert!(removals.iter().all(|m| m.as_object().unwrap().len() == 2), "a removal names only the stroke");
}

#[test]
fn guests_cannot_draw_when_only_the_host_may_and_a_mode_change_stops_drawing() {
    let invite = host_invite();
    let (mut board, me) = board_for(&invite);
    let host = uuid();
    let mut mesh = FakeMesh::with(&[(&host, Role::Host)]);
    let all = ctx(1000, ALL, Role::Guest);
    board.set_mode(&all, &mut mesh);
    assert!(board.begin_stroke(&all, &mut mesh, 0, 0, 100.0, 100.0));
    board.extend_stroke(&all, &mut mesh, 500.0, 500.0);
    let host_only = ctx(1050, WhiteboardMode::Host, Role::Guest);
    board.set_mode(&host_only, &mut mesh);
    let view = board.take_view(&host_only).unwrap();
    assert_eq!(view.announcement, mode_text(WhiteboardMode::Host));
    assert!(!view.may_draw);
    board.tick(&ctx(1100, WhiteboardMode::Host, Role::Guest), &mut mesh);
    assert!(mesh.broadcasts.is_empty(), "nothing goes out that receivers would reject");
    assert!(!board.begin_stroke(&host_only, &mut mesh, 0, 0, 1.0, 1.0));
    assert!(!board.undo(&host_only, &mut mesh));
    assert_eq!(board.take_view(&host_only).unwrap().refused, 2);
    // The host may draw in this mode, nobody when it is off; the mode found on joining is not
    // announced.
    let host_ctx = ctx(1200, WhiteboardMode::Host, Role::Host);
    assert!(board.begin_stroke(&host_ctx, &mut mesh, 0, 0, 1.0, 1.0));
    let mut fresh = Whiteboard::new(&me, &invite.room_id, invite.host_public.clone());
    let mut joining = ctx(1000, WhiteboardMode::Off, Role::Host);
    joining.joined = false;
    fresh.set_mode(&joining, &mut mesh);
    assert!(fresh.take_view(&joining).unwrap().announcement.is_empty());
    assert!(!fresh.begin_stroke(&joining, &mut mesh, 0, 0, 1.0, 1.0));
    // Not admitted (yet or any more): no drawing.
    let mut waiting = ctx(1000, ALL, Role::Guest);
    waiting.admitted = false;
    assert!(!fresh.begin_stroke(&waiting, &mut mesh, 0, 0, 1.0, 1.0));
}

#[test]
fn host_clears_are_verified_applied_once_and_passed_on() {
    let invite = host_invite();
    let (mut board, _) = board_for(&invite);
    let (host, guest) = (uuid(), uuid());
    let mut mesh = FakeMesh::with(&[(&host, Role::Host), (&guest, Role::Guest)]);
    let now = now_ms();
    board.begin_sync(false, now);
    let c = ctx(now, ALL, Role::Guest);
    board.receive(&c, &mut mesh, &guest, Role::Guest, &part(&uuid(), 0, 0, 0, json!([1, 1])));
    let token = wb::sign_whiteboard_clear(&invite).unwrap();
    // A forged clear (another key) changes nothing and produces a notice.
    let forged = wb::sign_whiteboard_clear(&host_invite()).unwrap();
    board.receive(&c, &mut mesh, &guest, Role::Guest, &json!({ "type": "wb-clear", "token": forged }));
    assert_eq!(board.board().strokes().len(), 1);
    assert_eq!(board.take_notices(), vec![INVALID_HOST_TEXT.to_owned()]);
    let mut elsewhere = invite.clone();
    elsewhere.room_id = uuid();
    let other_room = wb::sign_whiteboard_clear(&elsewhere).unwrap();
    board.receive(&c, &mut mesh, &host, Role::Host, &json!({ "type": "wb-clear", "token": other_room }));
    assert_eq!(board.board().strokes().len(), 1);
    board.take_notices();
    // The real clear: applied, announced, passed on once to everybody but the sender.
    board.receive(&c, &mut mesh, &host, Role::Host, &json!({ "type": "wb-clear", "token": token }));
    assert!(board.board().strokes().is_empty());
    assert_eq!(board.take_notices(), vec![CLEARED_TEXT.to_owned()]);
    assert_eq!(mesh.broadcasts.len(), 1);
    assert_eq!(mesh.broadcasts[0], (json!({ "type": "wb-clear", "token": token }), Some(host.clone())));
    // A stroke drawn afterwards survives a repeated delivery of the same clear.
    board.receive(&c, &mut mesh, &guest, Role::Guest, &part(&uuid(), 0, 0, 0, json!([2, 2])));
    board.receive(&c, &mut mesh, &guest, Role::Guest, &json!({ "type": "wb-clear", "token": token }));
    assert_eq!(board.board().strokes().len(), 1);
    assert_eq!(mesh.broadcasts.len(), 1, "passed on only once");
    assert_eq!(board.take_view(&c).unwrap().clears, 1);
    // A clear signed before this device was admitted is replayed by a guest: ignored, not
    // passed on.
    let (mut late, _) = board_for(&invite);
    let mut mesh = FakeMesh::with(&[(&host, Role::Host), (&guest, Role::Guest)]);
    let old = sign_whiteboard_clear_at(&invite, now_s() - 20).unwrap();
    late.begin_sync(false, now_ms());
    late.receive(&c, &mut mesh, &guest, Role::Guest, &part(&uuid(), 0, 0, 0, json!([3, 3])));
    late.receive(&c, &mut mesh, &guest, Role::Guest, &json!({ "type": "wb-clear", "token": old }));
    assert_eq!(late.board().strokes().len(), 1);
    assert!(mesh.broadcasts.is_empty() && late.take_notices().is_empty());
    // Only a host clears for everybody; it sees no toast for its own clear.
    assert!(late.clear_all(&c, &mut mesh, &invite).is_err());
    let host_ctx = ctx(now_ms(), ALL, Role::Host);
    late.clear_all(&host_ctx, &mut mesh, &invite).unwrap();
    assert!(late.board().strokes().is_empty());
    assert!(late.take_notices().is_empty());
    let passed = mesh.broadcast_of("wb-clear");
    assert_eq!(passed.len(), 1);
    assert!(wb::verify_whiteboard_clear(passed[0]["token"].as_str().unwrap(), &invite.host_public, &invite.room_id).is_ok());
    // A guest's flood of clears is checked at most 30 times in 10 seconds.
    let (mut flooded, _) = board_for(&invite);
    for _ in 0..40 {
        flooded.receive(&c, &mut mesh, &guest, Role::Guest, &json!({ "type": "wb-clear", "token": forged }));
    }
    assert_eq!(flooded.take_notices().len(), 30);
}

/// A snapshot part as the host or a guest would send it.
fn snapshot(request: &str, part: u32, done: bool, strokes: Vec<SnapshotStroke>, cleared: Vec<String>) -> Value {
    serde_json::to_value(wb::SnapshotPart { kind: "wb-snapshot", request: request.to_owned(), part, done, strokes, cleared }).unwrap()
}

fn sstroke(author: &str, points: Vec<u16>) -> SnapshotStroke {
    SnapshotStroke { author: author.to_owned(), id: uuid(), color: 1, width: 0, points }
}

#[test]
fn a_late_joiner_asks_the_host_first_and_accepts_only_the_snapshot_it_asked_for() {
    let invite = host_invite();
    let (mut board, me) = board_for(&invite);
    let (host, guest, stranger) = (uuid(), uuid(), uuid());
    let mut mesh = FakeMesh::with(&[(&guest, Role::Guest)]);
    let t0 = 10_000;
    board.begin_sync(true, t0);
    assert!(board.loading() && !board.complete());
    // Only a guest channel is open: the host gets a head start of 2.5 s.
    board.control_ready(&ctx(t0 + 100, ALL, Role::Guest), &mut mesh, &guest);
    assert!(mesh.sent_to(&guest, "wb-sync").is_empty());
    assert_eq!(board.next_deadline(), Some(t0 + 100 + HOST_PREFERENCE_MS));
    // The host's channel opens within the head start: it is asked.
    mesh.open.push((host.clone(), Role::Host));
    mesh.known.insert(host.clone());
    board.control_ready(&ctx(t0 + 1000, ALL, Role::Guest), &mut mesh, &host);
    let requests = mesh.sent_to(&host, "wb-sync");
    assert_eq!(requests.len(), 1);
    let request = requests[0]["id"].as_str().unwrap().to_owned();
    let c = ctx(t0 + 1200, ALL, Role::Guest);
    let known_stroke = sstroke(&guest, vec![1, 1]);
    let unknown_stroke = sstroke(&stranger, vec![2, 2]);
    // Not asked for: from a guest, another request id, a later part first.
    board.receive(&c, &mut mesh, &guest, Role::Guest, &snapshot(&request, 0, true, vec![known_stroke.clone()], vec![]));
    board.receive(&c, &mut mesh, &host, Role::Host, &snapshot(&uuid(), 0, true, vec![known_stroke.clone()], vec![]));
    board.receive(&c, &mut mesh, &host, Role::Host, &snapshot(&request, 1, true, vec![known_stroke.clone()], vec![]));
    assert!(board.board().strokes().is_empty() && board.loading());
    // The host's snapshot, in order. It vouches for any author, but never for this device's
    // own strokes or those of removed participants.
    mesh.revoked.insert(uuid());
    let revoked = mesh.revoked.iter().next().unwrap().clone();
    board.receive(
        &c,
        &mut mesh,
        &host,
        Role::Host,
        &snapshot(&request, 0, false, vec![known_stroke.clone(), sstroke(&me, vec![3, 3]), sstroke(&revoked, vec![4, 4])], vec![]),
    );
    assert_eq!(board.board().strokes().len(), 1);
    assert!(board.loading());
    board.receive(&c, &mut mesh, &host, Role::Host, &snapshot(&request, 1, true, vec![unknown_stroke.clone()], vec![]));
    assert_eq!(board.board().strokes().len(), 2);
    assert!(!board.loading() && board.complete());
    // Snapshot strokes accept no live continuation.
    let key = stroke_key(&guest, &known_stroke.id);
    board.receive(&c, &mut mesh, &guest, Role::Guest, &part(&known_stroke.id, 1, 1, 0, json!([9, 9])));
    assert_eq!(board.board().get(&key).unwrap().points, vec![1, 1]);
    let view = board.take_view(&c).unwrap();
    assert!(view.activity >= 1 && !view.loading);
}

#[test]
fn without_a_host_a_guest_is_asked_after_the_head_start_and_unanswered_requests_move_on() {
    let invite = host_invite();
    let (mut board, _) = board_for(&invite);
    let (a, b, stranger) = (uuid(), uuid(), uuid());
    let mut mesh = FakeMesh::with(&[(&a, Role::Guest), (&b, Role::Guest)]);
    let t0 = 50_000;
    board.begin_sync(true, t0);
    board.control_ready(&ctx(t0, ALL, Role::Guest), &mut mesh, &a);
    board.tick(&ctx(t0 + HOST_PREFERENCE_MS - 1, ALL, Role::Guest), &mut mesh);
    assert!(mesh.syncs().is_empty());
    board.tick(&ctx(t0 + HOST_PREFERENCE_MS, ALL, Role::Guest), &mut mesh);
    assert_eq!(mesh.syncs().len(), 1);
    let first = mesh.syncs()[0].0.clone();
    // No answer within 6 s: the other guest is asked.
    board.tick(&ctx(t0 + HOST_PREFERENCE_MS + BOARD_REQUEST_MS, ALL, Role::Guest), &mut mesh);
    assert_eq!(mesh.syncs().len(), 2);
    let second = mesh.syncs()[1].0.clone();
    assert_ne!(first, second);
    // A guest vouches only for participants this device knows as admitted.
    let request = mesh.syncs()[1].1["id"].as_str().unwrap().to_owned();
    let c = ctx(t0 + 9000, ALL, Role::Guest);
    board.receive(&c, &mut mesh, &second, Role::Guest, &snapshot(&request, 0, true, vec![sstroke(&first, vec![1, 1]), sstroke(&stranger, vec![2, 2])], vec![]));
    assert_eq!(board.board().strokes().len(), 1);
    assert_eq!(board.board().strokes()[0].author, first);
    assert!(board.complete());
    // Under "Nur Gastgeber" no guest is asked, and guest snapshots are not taken.
    let (mut strict, _) = board_for(&invite);
    let mut mesh = FakeMesh::with(&[(&a, Role::Guest)]);
    strict.begin_sync(true, t0);
    let host_only = ctx(t0 + 10_000, WhiteboardMode::Host, Role::Guest);
    strict.control_ready(&host_only, &mut mesh, &a);
    strict.tick(&ctx(t0 + 20_000, WhiteboardMode::Host, Role::Guest), &mut mesh);
    assert!(mesh.sent_to(&a, "wb-sync").is_empty());
    // Giving up after 20 s hides the hint but does not make the board complete.
    assert!(!strict.loading() && !strict.complete());
    strict.receive(&host_only, &mut mesh, &a, Role::Guest, &json!({ "type": "wb-sync", "id": uuid() }));
    assert!(mesh.sent_to(&a, "wb-snapshot").is_empty(), "an incomplete board is not handed out");
}

#[test]
fn a_clear_during_a_transfer_asks_again_and_only_a_snapshot_with_the_clear_is_taken() {
    let invite = host_invite();
    let (mut board, _) = board_for(&invite);
    let (host, guest) = (uuid(), uuid());
    let mut mesh = FakeMesh::with(&[(&host, Role::Host), (&guest, Role::Guest)]);
    let t0 = now_ms();
    board.begin_sync(true, t0);
    board.control_ready(&ctx(t0, ALL, Role::Guest), &mut mesh, &host);
    let first = mesh.sent_to(&host, "wb-sync")[0]["id"].as_str().unwrap().to_owned();
    let token = wb::sign_whiteboard_clear(&invite).unwrap();
    let clear_id = wb::verify_whiteboard_clear(&token, &invite.host_public, &invite.room_id).unwrap().id;
    let c = ctx(t0 + 100, ALL, Role::Guest);
    board.receive(&c, &mut mesh, &host, Role::Host, &json!({ "type": "wb-clear", "token": token }));
    // Cleared: the board is complete now, and the host is asked again with a new request.
    assert!(board.complete());
    let requests = mesh.sent_to(&host, "wb-sync");
    assert_eq!(requests.len(), 2);
    let second = requests[1]["id"].as_str().unwrap().to_owned();
    assert_ne!(first, second);
    // The answer to the old request, and a new one that lacks the clear, are not taken.
    board.receive(&c, &mut mesh, &host, Role::Host, &snapshot(&first, 0, true, vec![sstroke(&guest, vec![1, 1])], vec![]));
    board.receive(&c, &mut mesh, &host, Role::Host, &snapshot(&second, 0, true, vec![sstroke(&guest, vec![1, 1])], vec![]));
    assert!(board.board().strokes().is_empty());
    // Asked again after a second.
    assert_eq!(board.next_deadline(), Some(t0 + 100 + BOARD_RETRY_MS));
    board.tick(&ctx(t0 + 100 + BOARD_RETRY_MS, ALL, Role::Guest), &mut mesh);
    let requests = mesh.sent_to(&host, "wb-sync");
    assert_eq!(requests.len(), 3);
    let third = requests[2]["id"].as_str().unwrap().to_owned();
    let fresh = sstroke(&guest, vec![2, 2]);
    board.receive(&c, &mut mesh, &host, Role::Host, &snapshot(&third, 0, true, vec![fresh.clone()], vec![clear_id]));
    assert_eq!(board.board().strokes().len(), 1);
    assert!(!board.loading());
}

#[test]
fn requests_are_answered_only_with_the_whole_board_and_within_limits() {
    let invite = host_invite();
    let (mut board, me) = board_for(&invite);
    let guest = uuid();
    let mut mesh = FakeMesh::with(&[(&guest, Role::Guest)]);
    // First in the room: the board is complete.
    board.begin_sync(false, 1000);
    let c = ctx(2000, ALL, Role::Guest);
    assert!(board.begin_stroke(&c, &mut mesh, 3, 1, 10.0, 10.0));
    board.end_stroke(&c, &mut mesh);
    for k in 0..5 {
        board.receive(&ctx(3000 + k, ALL, Role::Guest), &mut mesh, &guest, Role::Guest, &json!({ "type": "wb-sync", "id": uuid() }));
    }
    let answers = mesh.sent_to(&guest, "wb-snapshot");
    assert_eq!(answers.len(), 3, "three requests per minute and participant");
    let parsed = wb::parse_snapshot_part(&answers[0]).unwrap();
    assert!(parsed.done);
    assert_eq!(parsed.strokes[0].author, me);
    // A malformed request costs nothing and gets nothing.
    board.receive(&ctx(70_000, ALL, Role::Guest), &mut mesh, &guest, Role::Guest, &json!({ "type": "wb-sync", "id": "x" }));
    assert_eq!(mesh.sent_to(&guest, "wb-snapshot").len(), 3);
    // A guest gives none under "Nur Gastgeber" (receivers would not take it); a host does.
    board.receive(&ctx(80_000, WhiteboardMode::Host, Role::Guest), &mut mesh, &guest, Role::Guest, &json!({ "type": "wb-sync", "id": uuid() }));
    assert_eq!(mesh.sent_to(&guest, "wb-snapshot").len(), 3);
    board.receive(&ctx(80_000, WhiteboardMode::Off, Role::Host), &mut mesh, &guest, Role::Guest, &json!({ "type": "wb-sync", "id": uuid() }));
    assert_eq!(mesh.sent_to(&guest, "wb-snapshot").len(), 4);
}

#[test]
fn each_new_channel_gets_the_own_strokes_and_the_list_replaces_what_is_known_of_that_author() {
    let invite = host_invite();
    let (mut board, me) = board_for(&invite);
    let (peer, guest) = (uuid(), uuid());
    let mut mesh = FakeMesh::with(&[(&peer, Role::Guest), (&guest, Role::Guest)]);
    let c = ctx(1000, ALL, Role::Guest);
    // Two own strokes, the second still being drawn with points not yet sent.
    assert!(board.begin_stroke(&c, &mut mesh, 0, 0, 100.0, 100.0));
    board.end_stroke(&c, &mut mesh);
    assert!(board.begin_stroke(&c, &mut mesh, 1, 1, 200.0, 200.0));
    board.tick(&ctx(1000 + FLUSH_MS, ALL, Role::Guest), &mut mesh);
    board.extend_stroke(&ctx(1100, ALL, Role::Guest), &mut mesh, 300.0, 300.0);
    board.control_ready(&ctx(1110, ALL, Role::Guest), &mut mesh, &peer);
    let lists = mesh.sent_to(&peer, "wb-own");
    assert_eq!(lists.len(), 1);
    let list = wb::parse_own_part(&lists[0]).unwrap();
    assert_eq!(list.strokes.len(), 2);
    assert_eq!((list.strokes[0].points.clone(), list.strokes[0].next), (vec![100, 100], 0));
    assert_eq!((list.strokes[1].points.clone(), list.strokes[1].next), (vec![200, 200], 1), "only sent points, then live");
    assert!(lists[0].get("author").is_none());
    assert_eq!(board.board().count(&me), 2);

    // Receiving: the author's list replaces older copies and drops strokes it no longer has.
    let (a, b) = (uuid(), uuid());
    board.receive(&c, &mut mesh, &guest, Role::Guest, &part(&a, 0, 0, 0, json!([1, 1])));
    board.receive(&c, &mut mesh, &guest, Role::Guest, &part(&b, 0, 0, 0, json!([2, 2])));
    let own = |strokes: Value, cleared: Value| json!({ "type": "wb-own", "part": 0, "done": true, "strokes": strokes, "cleared": cleared });
    board.receive(&c, &mut mesh, &guest, Role::Guest, &own(json!([{ "id": a, "color": 0, "width": 0, "points": [1, 1, 5, 5], "next": 2 }]), json!([])));
    assert_eq!(board.board().count(&guest), 1);
    let stroke = board.board().get(&stroke_key(&guest, &a)).unwrap().clone();
    assert_eq!((stroke.points.clone(), stroke.next_part), (vec![1, 1, 5, 5], 2));
    board.receive(&c, &mut mesh, &guest, Role::Guest, &part(&a, 2, 0, 0, json!([6, 6])));
    assert_eq!(board.board().get(&stroke_key(&guest, &a)).unwrap().points.len(), 6, "continues live");
    // Under "Nur Gastgeber" a guest's list is ignored.
    board.receive(&ctx(1200, WhiteboardMode::Host, Role::Guest), &mut mesh, &guest, Role::Guest, &own(json!([]), json!([])));
    assert_eq!(board.board().count(&guest), 1);
    // A list that does not know a clear applied here within the last minute is ignored.
    let now = now_ms();
    let token = wb::sign_whiteboard_clear(&invite).unwrap();
    let clear_id = wb::verify_whiteboard_clear(&token, &invite.host_public, &invite.room_id).unwrap().id;
    let host = uuid();
    mesh.open.push((host.clone(), Role::Host));
    board.receive(&ctx(now, ALL, Role::Guest), &mut mesh, &host, Role::Host, &json!({ "type": "wb-clear", "token": token }));
    let stale = own(json!([{ "id": uuid(), "color": 0, "width": 0, "points": [7, 7], "next": 0 }]), json!([]));
    board.receive(&ctx(now + 1000, ALL, Role::Guest), &mut mesh, &guest, Role::Guest, &stale);
    assert_eq!(board.board().count(&guest), 0);
    let current = own(json!([{ "id": uuid(), "color": 0, "width": 0, "points": [7, 7], "next": 0 }]), json!([clear_id]));
    board.receive(&ctx(now + 1000, ALL, Role::Guest), &mut mesh, &guest, Role::Guest, &current);
    assert_eq!(board.board().count(&guest), 1);
}

#[test]
fn board_points_are_rounded_and_clamped_like_the_browser() {
    assert_eq!(board_point(12.5, 99.4), [13, 99]);
    assert_eq!(board_point(-1.0, 1e9), [0, 10_000]);
    assert_eq!(board_point(f64::NAN, 5000.0), [0, 5000]);
}

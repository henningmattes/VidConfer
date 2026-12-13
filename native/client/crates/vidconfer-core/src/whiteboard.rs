//! The shared whiteboard: port of apps/web/src/whiteboard.ts (`Board`) and of the whiteboard
//! parts of apps/web/src/conference.ts (drawing, sending, receiving, clearing, the snapshot
//! sync of late joiners and the own-stroke lists of new channels).
//!
//! [`Whiteboard`] owns no connection. The session hands it a [`Ctx`] (time, host-signed mode,
//! the local role, admission) and a [`Mesh`] (open data channels, admitted and revoked
//! participants, sending) for every call, so the rules can be tested without WebRTC and a
//! native host can use the same code: the local role is a parameter, never assumed.
//!
//! Who drew a stroke is always the peer of the data channel it arrived on (its host-signed
//! admission), never a field of a message. Every receiver enforces the host-signed mode, its
//! per-sender limit and the board caps itself. Times are milliseconds since the epoch.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use serde_json::{Value, json};
use vidconfer_protocol::chat::RateLimit;
use vidconfer_protocol::whiteboard::{
    self as wb, MAX_BOARD_POINTS, MAX_BOARD_STROKES, MAX_PART_POINTS, MAX_SNAPSHOT_PARTS, MAX_STROKE_POINTS,
    OwnStroke, SnapshotStroke, StrokePart, WHITEBOARD_ASPECT, WHITEBOARD_COLORS, WHITEBOARD_SCALE, WHITEBOARD_WIDTHS,
};
use vidconfer_protocol::{Invite, PublicJwk, Role, WhiteboardMode};

/// Drawing sends the newest points about every 80 ms; tiny movements are skipped.
pub const FLUSH_MS: i64 = 80;
pub const MIN_STEP: i64 = 6;
/// The eraser's reach in board units (plus half the stroke width).
pub const ERASER_RADIUS: f64 = 90.0;
pub const MAX_OUTBOX: usize = 600;
/// What exceeds the own send limit waits this long before the next attempt.
const OUTBOX_RETRY_MS: i64 = 200;
/// A new participant asks the host for the board first. Without a host channel shortly after
/// joining it asks a guest (only while everybody may draw), and after a while it continues
/// with what it has.
pub const HOST_PREFERENCE_MS: i64 = 2500;
pub const BOARD_REQUEST_MS: i64 = 6000;
pub const BOARD_GIVE_UP_MS: i64 = 20_000;
/// A snapshot that lacks a clear applied here is asked for again after a moment, twice.
pub const BOARD_RETRY_MS: i64 = 1000;
pub const BOARD_RETRIES: u32 = 2;
/// Clears signed this long before this device was admitted are older than anything it holds;
/// tokens stay valid for 45 seconds and could otherwise be replayed against it.
pub const CLOCK_MARGIN_MS: i64 = 5000;
/// An own-stroke list must include every clear applied here this recently.
pub const RECENT_CLEAR_MS: i64 = 60_000;
/// Removed strokes are remembered, so a late part or snapshot cannot bring them back.
const REMEMBERED: usize = 4 * MAX_BOARD_STROKES;
/// `nextPart` of strokes that accept no live part (from a snapshot): `Infinity` in TypeScript.
pub const NO_PART: u32 = u32::MAX;

pub const CLEARED_TEXT: &str = "Der Gastgeber hat das Whiteboard für alle gelöscht.";
pub const FULL_TEXT: &str =
    "Das Whiteboard ist voll. Neue Striche gehen erst wieder, wenn Striche entfernt werden oder der Gastgeber alles löscht.";
pub const INVALID_HOST_TEXT: &str = "Eine ungültige Gastgebernachricht wurde abgewiesen.";

/// `WHITEBOARD_MODE_TEXT`: the announcement of a mode change during the call.
pub fn mode_text(mode: WhiteboardMode) -> &'static str {
    match mode {
        WhiteboardMode::All => "Whiteboard: Alle dürfen zeichnen.",
        WhiteboardMode::Host => "Whiteboard: Nur der Gastgeber darf zeichnen.",
        WhiteboardMode::Off => "Whiteboard: Der Gastgeber hat das Whiteboard ausgeschaltet.",
    }
}

/// `boardPoint(x, y)`: board units, rounded and clamped to 0…10 000 (NaN becomes 0).
pub fn board_point(x: f64, y: f64) -> [u16; 2] {
    let clamp = |v: f64| if v.is_nan() { 0 } else { v.clamp(0.0, WHITEBOARD_SCALE as f64).round() as u16 };
    [clamp(x), clamp(y)]
}

pub fn stroke_key(author: &str, id: &str) -> String {
    format!("{author}:{id}")
}

/// A stroke as this device knows it. `points` is the flat list x0, y0, x1, y1, … in board
/// coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stroke {
    pub key: String,
    pub author: String,
    pub id: String,
    pub color: u8,
    pub width: u8,
    pub points: Vec<u16>,
    /// The next live part this stroke accepts; [`NO_PART`] for strokes from a snapshot.
    pub next_part: u32,
}

/// Distance from a point to a polyline, in units of the board width.
fn distance(points: &[u16], x: f64, y: f64) -> f64 {
    let k = 1.0 / WHITEBOARD_ASPECT;
    let py = y * k;
    let mut best = f64::INFINITY;
    let mut i = 0;
    while i + 1 < points.len() {
        let ax = points[i] as f64;
        let ay = points[i + 1] as f64 * k;
        let (bx, by) = if i + 2 < points.len() { (points[i + 2] as f64, points[i + 3] as f64 * k) } else { (ax, ay) };
        let (dx, dy) = (bx - ax, by - ay);
        let length = dx * dx + dy * dy;
        let t = if length > 0.0 { (((x - ax) * dx + (py - ay) * dy) / length).clamp(0.0, 1.0) } else { 0.0 };
        best = best.min((x - (ax + t * dx)).hypot(py - (ay + t * dy)));
        i += 2;
    }
    best
}

/// The whiteboard as this device knows it, in the order strokes arrived (`Board` of
/// whiteboard.ts). It enforces the size caps for every stroke, whatever its source, and
/// remembers removed strokes. Who may add or remove what is decided by [`Whiteboard`], which
/// knows the authenticated sender.
#[derive(Debug, Default)]
pub struct Board {
    strokes: Vec<Arc<Stroke>>,
    points: usize,
    removed: VecDeque<String>,
    removed_set: HashSet<String>,
    /// Increases with every change.
    revision: u64,
}

impl Board {
    pub fn strokes(&self) -> &[Arc<Stroke>] {
        &self.strokes
    }
    /// Points on the board.
    pub fn points(&self) -> usize {
        self.points
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn full(&self) -> bool {
        self.points >= MAX_BOARD_POINTS || self.strokes.len() >= MAX_BOARD_STROKES
    }
    fn position(&self, key: &str) -> Option<usize> {
        self.strokes.iter().position(|s| s.key == key)
    }
    pub fn get(&self, key: &str) -> Option<&Arc<Stroke>> {
        self.strokes.iter().find(|s| s.key == key)
    }
    fn forget(&mut self, key: &str) {
        if self.removed_set.insert(key.to_owned()) {
            self.removed.push_back(key.to_owned());
        }
        if self.removed.len() > REMEMBERED {
            if let Some(old) = self.removed.pop_front() {
                self.removed_set.remove(&old);
            }
        }
    }
    fn take(&mut self, index: usize) -> Arc<Stroke> {
        let stroke = self.strokes.remove(index);
        self.points -= stroke.points.len() / 2;
        self.revision += 1;
        stroke
    }
    /// A new stroke with its first points. Nothing happens if the stroke exists, was removed
    /// before or the board is full; points beyond the caps are cut off.
    pub fn start(&mut self, author: &str, id: &str, color: u8, width: u8, points: &[u16], next_part: u32) -> bool {
        let key = stroke_key(author, id);
        if self.position(&key).is_some() || self.removed_set.contains(&key) || self.full() || points.len() < 2 {
            return false;
        }
        let room = MAX_STROKE_POINTS.min(MAX_BOARD_POINTS - self.points);
        let points = points[..points.len().min(2 * room)].to_vec();
        self.points += points.len() / 2;
        self.strokes.push(Arc::new(Stroke { key, author: author.to_owned(), id: id.to_owned(), color, width, points, next_part }));
        self.revision += 1;
        true
    }
    /// Returns how many points were accepted.
    pub fn append(&mut self, key: &str, points: &[u16]) -> usize {
        let Some(index) = self.position(key) else { return 0 };
        let have = self.strokes[index].points.len() / 2;
        let accepted = (points.len() / 2).min(MAX_STROKE_POINTS - have).min(MAX_BOARD_POINTS - self.points);
        if accepted == 0 {
            return 0;
        }
        Arc::make_mut(&mut self.strokes[index]).points.extend_from_slice(&points[..2 * accepted]);
        self.points += accepted;
        self.revision += 1;
        accepted
    }
    /// A validated live part. Its author is the authenticated sender, so a part can only
    /// continue that sender's own stroke, in order and with unchanged colour and width.
    pub fn apply_part(&mut self, author: &str, part: &StrokePart) -> bool {
        if part.part == 0 {
            return self.start(author, &part.id, part.color, part.width, &part.points, 1);
        }
        let key = stroke_key(author, &part.id);
        let Some(index) = self.position(&key) else { return false };
        let stroke = &self.strokes[index];
        if stroke.next_part != part.part || stroke.color != part.color || stroke.width != part.width {
            return false;
        }
        Arc::make_mut(&mut self.strokes[index]).next_part += 1;
        self.append(&key, &part.points) > 0
    }
    pub fn remove(&mut self, key: &str) -> bool {
        self.forget(key);
        match self.position(key) {
            Some(index) => {
                self.take(index);
                true
            }
            None => false,
        }
    }
    /// The author's own list is authoritative for its strokes: strokes it no longer has
    /// disappear, without being remembered as removed (the author may still send them live).
    pub fn prune(&mut self, author: &str, keep: &HashSet<String>) -> bool {
        let before = self.strokes.len();
        let mut gone = 0;
        self.strokes.retain(|s| {
            let drop = s.author == author && !keep.contains(&s.id);
            if drop {
                gone += s.points.len() / 2;
            }
            !drop
        });
        self.points -= gone;
        let changed = self.strokes.len() != before;
        if changed {
            self.revision += 1;
        }
        changed
    }
    /// A stroke as its author reports it. A differing copy, for example an older one from a
    /// snapshot, is replaced; a stroke removed here before stays removed.
    pub fn adopt(&mut self, author: &str, own: &OwnStroke) -> bool {
        let key = stroke_key(author, &own.id);
        let next_part = if own.next == 0 { NO_PART } else { own.next };
        let known = match self.position(&key) {
            Some(index) => {
                let s = &self.strokes[index];
                if s.points.len() == own.points.len() && s.next_part == next_part {
                    return false;
                }
                self.take(index);
                true
            }
            None => false,
        };
        let added = self.start(author, &own.id, own.color, own.width, &own.points, next_part);
        added && !known
    }
    /// Strokes of removed participants disappear with them.
    pub fn remove_authors(&mut self, authors: &HashSet<String>) -> bool {
        let gone: Vec<String> = self.strokes.iter().filter(|s| authors.contains(&s.author)).map(|s| s.key.clone()).collect();
        for key in &gone {
            self.remove(key);
        }
        !gone.is_empty()
    }
    pub fn clear(&mut self) {
        let keys: Vec<String> = self.strokes.iter().map(|s| s.key.clone()).collect();
        for key in keys {
            self.forget(&key);
        }
        self.strokes.clear();
        self.points = 0;
        self.revision += 1;
    }
    /// Adds validated snapshot strokes that are not known yet, up to the caps.
    pub fn merge(&mut self, strokes: &[SnapshotStroke]) -> usize {
        let mut added = 0;
        for s in strokes {
            if self.full() {
                break;
            }
            if self.start(&s.author, &s.id, s.color, s.width, &s.points, NO_PART) {
                added += 1;
            }
        }
        added
    }
    pub fn snapshot(&self) -> Vec<SnapshotStroke> {
        self.strokes
            .iter()
            .map(|s| SnapshotStroke { author: s.author.clone(), id: s.id.clone(), color: s.color, width: s.width, points: s.points.clone() })
            .collect()
    }
    pub fn count(&self, author: &str) -> usize {
        self.strokes.iter().filter(|s| s.author == author).count()
    }
    pub fn last_of(&self, author: &str) -> Option<Arc<Stroke>> {
        self.strokes.iter().rev().find(|s| s.author == author).cloned()
    }
    /// The newest stroke of `author` that passes within `radius` (board width units).
    pub fn hit(&self, author: &str, x: f64, y: f64, radius: f64) -> Option<Arc<Stroke>> {
        self.strokes
            .iter()
            .rev()
            .find(|s| {
                s.author == author
                    && distance(&s.points, x, y) <= radius + WHITEBOARD_WIDTHS[s.width as usize].0 as f64 / 2.0
            })
            .cloned()
    }
}

/// What the whiteboard needs to know about the call for one operation.
#[derive(Debug, Clone, Copy)]
pub struct Ctx {
    pub now: i64,
    /// The host-signed whiteboard mode of the current room state.
    pub mode: WhiteboardMode,
    /// The role of this device's own admission.
    pub role: Role,
    /// This device is admitted (holds a valid certificate).
    pub admitted: bool,
    /// The call is over or being left.
    pub stopped: bool,
    /// This device was admitted before (mode changes are announced only then).
    pub joined: bool,
}

impl Ctx {
    /// `mayDrawNow()`.
    pub fn may_draw(&self) -> bool {
        !self.stopped && self.admitted && wb::may_draw(self.mode, self.role)
    }
}

/// The direct connections, as the whiteboard sees them (`Mesh` of mesh.ts).
pub trait Mesh {
    /// Participants with an open, authenticated data channel and their role.
    fn open_peers(&self) -> Vec<(String, Role)>;
    /// Whether this device knows `peer` as an admitted participant.
    fn is_known(&self, peer: &str) -> bool;
    fn is_revoked(&self, peer: &str) -> bool;
    /// One participant only, for example a snapshot it asked for.
    fn send_to(&mut self, peer: &str, message: &Value) -> bool;
    /// Every directly connected participant except `except`; returns how many got it.
    fn broadcast(&mut self, message: &Value, except: Option<&str>) -> usize;
}

/// What the interface shows of the whiteboard.
#[derive(Debug, Clone, Default)]
pub struct WhiteboardView {
    /// In the order they arrived (later strokes paint over earlier ones).
    pub strokes: Arc<Vec<Arc<Stroke>>>,
    /// Changes with every change of `strokes`.
    pub revision: u64,
    /// This device's own peer id (author of its own strokes).
    pub me: String,
    pub mode: WhiteboardMode,
    /// This device may draw now (admitted, mode and role allow it).
    pub may_draw: bool,
    /// This device is the host: it may clear the board for everybody.
    pub host: bool,
    pub own: usize,
    pub full: bool,
    /// Waiting for the board of the others (late join).
    pub loading: bool,
    /// Counts new strokes of others and received snapshots, for a hint on the closed board.
    pub activity: u64,
    /// Screen-reader announcement (mode changes, clears, full board).
    pub announcement: String,
    /// Diagnostics: local drawing attempts refused by the mode, clears applied here, messages
    /// sent.
    pub refused: u32,
    pub clears: u32,
    pub sent: u64,
}

struct Drawing {
    key: String,
    id: String,
    color: u8,
    width: u8,
    part: u32,
    /// Points drawn but not sent yet.
    pending: Vec<u16>,
    flush_at: Option<i64>,
}

struct BoardRequest {
    peer: String,
    id: String,
    part: u32,
    deadline: i64,
}

struct OwnList {
    part: u32,
    ids: HashSet<String>,
}

#[derive(PartialEq, Clone, Default)]
struct Signature {
    revision: u64,
    mode: WhiteboardMode,
    may_draw: bool,
    host: bool,
    loading: bool,
    activity: u64,
    announcement: String,
    refused: u32,
    clears: u32,
}

/// The whiteboard part of the conference (conference.ts).
pub struct Whiteboard {
    me: String,
    room: String,
    host_public: PublicJwk,
    board: Board,
    mode: WhiteboardMode,
    receive_limit: RateLimit,
    send_limit: RateLimit,
    sync_limit: RateLimit,
    clear_limit: RateLimit,
    /// IDs of host-signed clears known here, oldest first, with the time this device applied
    /// them (0 if it only learned them from a snapshot). Each clear applies once.
    clears: Vec<(String, i64)>,
    drawing: Option<Drawing>,
    outbox: VecDeque<Value>,
    outbox_at: Option<i64>,
    /// Whether this device has the whole board and may hand it to others: it was first in
    /// the room, received a complete snapshot, or applied a clear. Giving up is not enough.
    complete: bool,
    /// Whether this device still asks others for a snapshot.
    wanted: bool,
    /// When this device was admitted and when its first data channel opened.
    since: i64,
    opened_at: i64,
    request: Option<BoardRequest>,
    asked: HashSet<String>,
    retries: HashMap<String, u32>,
    /// Clears applied while waiting for a snapshot: a snapshot must already include them.
    sync_clears: HashSet<String>,
    retry_at: Option<i64>,
    give_up_at: Option<i64>,
    loading: bool,
    /// Own-stroke lists in transfer, and participants whose list is complete.
    own_lists: HashMap<String, OwnList>,
    own_listed: HashSet<String>,
    activity: u64,
    announcement: String,
    announce_toggle: bool,
    full: bool,
    refused: u32,
    clears_applied: u32,
    sent: u64,
    notices: Vec<String>,
    published: Option<Signature>,
}

impl Whiteboard {
    /// `me` is this device's peer id; clears must be signed by `host_public` for `room`.
    pub fn new(me: &str, room: &str, host_public: PublicJwk) -> Self {
        Whiteboard {
            me: me.to_owned(),
            room: room.to_owned(),
            host_public,
            board: Board::default(),
            mode: WhiteboardMode::All,
            receive_limit: RateLimit::new(wb::WHITEBOARD_RECEIVE_RATE.0, wb::WHITEBOARD_RECEIVE_RATE.1),
            send_limit: RateLimit::new(wb::WHITEBOARD_SEND_RATE.0, wb::WHITEBOARD_SEND_RATE.1),
            sync_limit: RateLimit::new(wb::WHITEBOARD_SYNC_RATE.0, wb::WHITEBOARD_SYNC_RATE.1),
            clear_limit: RateLimit::new(30, 10_000),
            clears: Vec::new(),
            drawing: None,
            outbox: VecDeque::new(),
            outbox_at: None,
            complete: true,
            wanted: false,
            since: 0,
            opened_at: 0,
            request: None,
            asked: HashSet::new(),
            retries: HashMap::new(),
            sync_clears: HashSet::new(),
            retry_at: None,
            give_up_at: None,
            loading: false,
            own_lists: HashMap::new(),
            own_listed: HashSet::new(),
            activity: 0,
            announcement: String::new(),
            announce_toggle: false,
            full: false,
            refused: 0,
            clears_applied: 0,
            sent: 0,
            notices: Vec::new(),
            published: None,
        }
    }

    pub fn board(&self) -> &Board {
        &self.board
    }
    /// Whether this device has the whole board (and answers snapshot requests).
    pub fn complete(&self) -> bool {
        self.complete
    }
    pub fn loading(&self) -> bool {
        self.loading
    }

    /// Notices (toasts) for the interface since the last call.
    pub fn take_notices(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notices)
    }

    fn signature(&self, ctx: &Ctx) -> Signature {
        Signature {
            revision: self.board.revision(),
            mode: ctx.mode,
            may_draw: ctx.may_draw(),
            host: ctx.role == Role::Host,
            loading: self.loading,
            activity: self.activity,
            announcement: self.announcement.clone(),
            refused: self.refused,
            clears: self.clears_applied,
        }
    }

    /// The view, if anything the interface shows changed since the last call.
    pub fn take_view(&mut self, ctx: &Ctx) -> Option<WhiteboardView> {
        let signature = self.signature(ctx);
        if self.published.as_ref() == Some(&signature) {
            return None;
        }
        self.published = Some(signature);
        Some(WhiteboardView {
            strokes: Arc::new(self.board.strokes().to_vec()),
            revision: self.board.revision(),
            me: self.me.clone(),
            mode: ctx.mode,
            may_draw: ctx.may_draw(),
            host: ctx.role == Role::Host,
            own: self.board.count(&self.me),
            full: self.board.full(),
            loading: self.loading,
            activity: self.activity,
            announcement: self.announcement.clone(),
            refused: self.refused,
            clears: self.clears_applied,
            sent: self.sent,
        })
    }

    fn announce(&mut self, text: &str) {
        // A repeated text is announced again thanks to an alternating invisible space.
        self.announce_toggle = !self.announce_toggle;
        self.announcement = if self.announce_toggle { text.to_owned() } else { format!("{text}\u{a0}") };
    }

    /// `boardChanged`: announces a board that just became full.
    fn changed(&mut self) {
        let full = self.board.full();
        if full && !self.full {
            self.announce(FULL_TEXT);
        }
        self.full = full;
    }

    // ------------------------------------------------------------------ room state

    /// `syncSettings()`: the host-signed mode in `ctx` may have changed. Changes during the
    /// call are announced; drawing stops if it is no longer allowed.
    pub fn set_mode(&mut self, ctx: &Ctx, mesh: &mut dyn Mesh) {
        if ctx.mode == self.mode {
            return;
        }
        self.mode = ctx.mode;
        if ctx.joined {
            self.announce(mode_text(ctx.mode));
        }
        if !ctx.may_draw() {
            self.stop_drawing();
        }
        self.request_board(ctx, mesh);
    }

    /// Strokes of participants the host removed disappear with them.
    pub fn remove_authors(&mut self, revoked: &HashSet<String>) {
        if self.board.remove_authors(revoked) {
            self.changed();
        }
    }

    /// The call ends: nothing more is sent or asked for.
    pub fn stop(&mut self) {
        self.stop_drawing();
        self.stop_sync();
    }

    // ------------------------------------------------------------------ drawing

    /// Coordinates are board units from 0 to 10 000. Returns false if drawing is not allowed
    /// or the board is full.
    pub fn begin_stroke(&mut self, ctx: &Ctx, mesh: &mut dyn Mesh, color: u8, width: u8, x: f64, y: f64) -> bool {
        self.end_stroke(ctx, mesh);
        if !ctx.may_draw() {
            self.refused += 1;
            return false;
        }
        if color as usize >= WHITEBOARD_COLORS.len() || width as usize >= WHITEBOARD_WIDTHS.len() {
            return false;
        }
        let point = board_point(x, y);
        let id = uuid::Uuid::new_v4().to_string();
        if !self.board.start(&self.me, &id, color, width, &point, 1) {
            return false;
        }
        self.changed();
        self.drawing = Some(Drawing {
            key: stroke_key(&self.me, &id),
            id,
            color,
            width,
            part: 0,
            pending: point.to_vec(),
            flush_at: Some(ctx.now + FLUSH_MS),
        });
        true
    }

    pub fn extend_stroke(&mut self, ctx: &Ctx, mesh: &mut dyn Mesh, x: f64, y: f64) {
        let Some(drawing) = &self.drawing else { return };
        if !ctx.may_draw() {
            return self.stop_drawing();
        }
        let point = board_point(x, y);
        let Some(stroke) = self.board.get(&drawing.key) else { return self.end_stroke(ctx, mesh) };
        let n = stroke.points.len();
        let (last_x, last_y) = (stroke.points[n - 2], stroke.points[n - 1]);
        if (point[0] as i64 - last_x as i64).abs() + (point[1] as i64 - last_y as i64).abs() < MIN_STEP {
            return;
        }
        // A very long stroke continues seamlessly as a new stroke.
        if n >= 2 * MAX_STROKE_POINTS {
            let (color, width) = (drawing.color, drawing.width);
            if !self.begin_stroke(ctx, mesh, color, width, last_x as f64, last_y as f64) {
                return;
            }
        }
        let key = self.drawing.as_ref().map(|d| d.key.clone()).unwrap_or_default();
        if self.board.append(&key, &point) == 0 {
            self.changed();
            return self.end_stroke(ctx, mesh);
        }
        self.changed();
        if let Some(drawing) = self.drawing.as_mut() {
            drawing.pending.extend_from_slice(&point);
            drawing.flush_at.get_or_insert(ctx.now + FLUSH_MS);
        }
    }

    pub fn end_stroke(&mut self, ctx: &Ctx, mesh: &mut dyn Mesh) {
        if let Some(mut drawing) = self.drawing.take() {
            self.flush_stroke(ctx, mesh, &mut drawing);
        }
    }

    fn flush_stroke(&mut self, ctx: &Ctx, mesh: &mut dyn Mesh, drawing: &mut Drawing) {
        drawing.flush_at = None;
        while !drawing.pending.is_empty() {
            let take = drawing.pending.len().min(2 * MAX_PART_POINTS);
            let points: Vec<u16> = drawing.pending.drain(..take).collect();
            let part = StrokePart::new(drawing.id.clone(), drawing.part, drawing.color, drawing.width, points);
            drawing.part += 1;
            self.queue(ctx, mesh, serde_json::to_value(part).unwrap_or_default());
        }
    }

    /// Drops the stroke in progress and everything not sent yet, for example when the mode no
    /// longer allows drawing: receivers would reject it anyway.
    fn stop_drawing(&mut self) {
        self.drawing = None;
        self.outbox.clear();
        self.outbox_at = None;
    }

    fn queue(&mut self, ctx: &Ctx, mesh: &mut dyn Mesh, message: Value) {
        if self.outbox.len() >= MAX_OUTBOX {
            return;
        }
        self.outbox.push_back(message);
        self.pump(ctx, mesh);
    }

    /// Sends in order and within the own rate limit; whatever exceeds it waits briefly.
    fn pump(&mut self, ctx: &Ctx, mesh: &mut dyn Mesh) {
        self.outbox_at = None;
        while let Some(message) = self.outbox.front() {
            if !ctx.may_draw() {
                self.outbox.clear();
                return;
            }
            if !self.send_limit.allow("self", ctx.now) {
                self.outbox_at = Some(ctx.now + OUTBOX_RETRY_MS);
                return;
            }
            mesh.broadcast(message, None);
            self.sent += 1;
            self.outbox.pop_front();
        }
    }

    /// Undo and the eraser remove only this participant's own strokes.
    pub fn undo(&mut self, ctx: &Ctx, mesh: &mut dyn Mesh) -> bool {
        if !ctx.may_draw() {
            self.refused += 1;
            return false;
        }
        self.end_stroke(ctx, mesh);
        match self.board.last_of(&self.me) {
            Some(stroke) => self.remove_own(ctx, mesh, &stroke),
            None => false,
        }
    }

    pub fn erase_at(&mut self, ctx: &Ctx, mesh: &mut dyn Mesh, x: f64, y: f64) -> bool {
        if !ctx.may_draw() {
            self.refused += 1;
            return false;
        }
        let [bx, by] = board_point(x, y);
        match self.board.hit(&self.me, bx as f64, by as f64, ERASER_RADIUS) {
            Some(stroke) => self.remove_own(ctx, mesh, &stroke),
            None => false,
        }
    }

    fn remove_own(&mut self, ctx: &Ctx, mesh: &mut dyn Mesh, stroke: &Stroke) -> bool {
        if self.drawing.as_ref().is_some_and(|d| d.key == stroke.key) {
            self.end_stroke(ctx, mesh);
        }
        self.board.remove(&stroke.key);
        self.changed();
        self.queue(ctx, mesh, json!({ "type": "wb-remove", "id": stroke.id }));
        true
    }

    /// Diagnostics for interop checks only: sends `message` as is to every connected
    /// participant, bypassing the local rules, to show that receivers enforce them.
    pub fn send_unchecked(&mut self, mesh: &mut dyn Mesh, message: &Value) -> usize {
        mesh.broadcast(message, None)
    }

    // ------------------------------------------------------------------ clearing

    /// "Alles löschen": only a host can sign the clear (`invite` must carry the host key).
    pub fn clear_all(&mut self, ctx: &Ctx, mesh: &mut dyn Mesh, invite: &Invite) -> Result<(), String> {
        if ctx.role != Role::Host || ctx.stopped || !ctx.admitted {
            return Err("Nur der Gastgeber kann das Whiteboard für alle löschen.".into());
        }
        let token = wb::sign_whiteboard_clear(invite).map_err(|e| e.to_string())?;
        self.apply_clear(ctx, mesh, &token, None)
    }

    fn receive_clear(&mut self, ctx: &Ctx, mesh: &mut dyn Mesh, token: &str, from: &str) {
        if !self.clear_limit.allow(from, ctx.now) {
            return;
        }
        if self.apply_clear(ctx, mesh, token, Some(from)).is_err() {
            self.notices.push(INVALID_HOST_TEXT.into());
        }
    }

    fn apply_clear(&mut self, ctx: &Ctx, mesh: &mut dyn Mesh, token: &str, from: Option<&str>) -> Result<(), String> {
        let clear = wb::verify_whiteboard_clear(token, &self.host_public, &self.room).map_err(|e| e.to_string())?;
        if ctx.stopped || self.clears.iter().any(|(id, _)| *id == clear.id) {
            return Ok(());
        }
        // Signed before this device was admitted: everything it holds is newer. A replay of
        // such a token changes nothing here and is not passed on.
        if clear.issued_at < self.since - CLOCK_MARGIN_MS {
            return Ok(());
        }
        self.remember_clear(&clear.id, true, ctx.now);
        self.stop_drawing();
        self.board.clear();
        self.changed();
        // After a clear the board is known everywhere: empty, plus what is drawn from now on.
        self.complete = true;
        if self.wanted {
            // A snapshot on its way may predate the clear. Ask again with a new request; from
            // now on a snapshot must include this clear.
            self.sync_clears.insert(clear.id.clone());
            let asked = self.request.as_ref().map(|r| r.peer.clone());
            self.cancel_request();
            if let Some(peer) = asked {
                self.asked.remove(&peer);
            }
            self.request_board(ctx, mesh);
        }
        self.clears_applied += 1;
        self.announce(CLEARED_TEXT);
        if ctx.role != Role::Host {
            self.notices.push(CLEARED_TEXT.into());
        }
        // Pass it on once, for participants without a direct connection to the host.
        mesh.broadcast(&json!({ "type": "wb-clear", "token": token }), from);
        Ok(())
    }

    /// `applied` is false for clears only learned from a snapshot.
    fn remember_clear(&mut self, id: &str, applied: bool, now: i64) {
        match self.clears.iter_mut().find(|(known, _)| known == id) {
            Some(entry) if applied => entry.1 = now,
            Some(_) => {}
            None => self.clears.push((id.to_owned(), if applied { now } else { 0 })),
        }
        if self.clears.len() > 4 * wb::MAX_CLEARED {
            self.clears.remove(0);
        }
    }

    fn clear_ids(&self) -> Vec<String> {
        self.clears.iter().map(|(id, _)| id.clone()).collect()
    }

    /// Clears this device applied itself within the last minute.
    fn recent_clears(&self, now: i64) -> Vec<String> {
        self.clears.iter().filter(|(_, at)| *at != 0 && now - at < RECENT_CLEAR_MS).map(|(id, _)| id.clone()).collect()
    }

    // ------------------------------------------------------------------ receiving

    /// A `wb-*` message from the data channel of `peer`, whose host-signed admission has
    /// `role`.
    pub fn receive(&mut self, ctx: &Ctx, mesh: &mut dyn Mesh, peer: &str, role: Role, value: &Value) {
        if ctx.stopped || mesh.is_revoked(peer) {
            return;
        }
        match value.get("type").and_then(Value::as_str) {
            Some(kind @ ("wb-stroke" | "wb-remove")) => {
                // Mode and limit apply before parsing, so rejected senders cost little.
                if !wb::may_draw(ctx.mode, role) || !self.receive_limit.allow(peer, ctx.now) {
                    return;
                }
                if kind == "wb-stroke" {
                    if let Some(part) = wb::parse_stroke_part(value) {
                        if self.board.apply_part(peer, &part) && part.part == 0 {
                            self.activity += 1;
                        }
                    }
                } else if let Some(id) = wb::parse_stroke_removal(value) {
                    self.board.remove(&stroke_key(peer, &id));
                }
                self.changed();
            }
            Some("wb-own") => self.receive_own(ctx, peer, role, value),
            Some("wb-clear") => {
                if let Some(token) = wb::parse_whiteboard_clear(value) {
                    self.receive_clear(ctx, mesh, &token, peer);
                }
            }
            Some("wb-sync") => self.answer_board(ctx, mesh, peer, value),
            Some("wb-snapshot") => self.receive_board(ctx, mesh, peer, role, value),
            _ => {}
        }
    }

    /// A data channel to `peer` has opened, for the first time or after a dropped connection:
    /// the participant gets this device's own strokes, and a newcomer asks for the board.
    pub fn control_ready(&mut self, ctx: &Ctx, mesh: &mut dyn Mesh, peer: &str) {
        self.send_own_strokes(ctx, mesh, peer);
        self.request_board(ctx, mesh);
    }

    /// Of a stroke still being drawn only the points already sent go; the rest follow live.
    fn send_own_strokes(&mut self, ctx: &Ctx, mesh: &mut dyn Mesh, peer: &str) {
        if !ctx.may_draw() {
            return;
        }
        let mut strokes = Vec::new();
        for s in self.board.strokes().iter().filter(|s| s.author == self.me) {
            let live = self.drawing.as_ref().filter(|d| d.key == s.key);
            let points = match live {
                Some(d) => &s.points[..s.points.len().saturating_sub(d.pending.len())],
                None => &s.points[..],
            };
            if !points.is_empty() {
                strokes.push(OwnStroke {
                    id: s.id.clone(),
                    color: s.color,
                    width: s.width,
                    points: points.to_vec(),
                    next: live.filter(|d| (d.part as usize) < MAX_STROKE_POINTS).map(|d| d.part).unwrap_or(0),
                });
            }
        }
        for part in wb::own_parts(&strokes, &self.clear_ids()) {
            if !mesh.send_to(peer, &serde_json::to_value(part).unwrap_or_default()) {
                return;
            }
        }
    }

    /// Another participant's own strokes; the channel is the author. Like drawing, this obeys
    /// the mode and the sender's limit. Once complete, the list replaces whatever this device
    /// holds of that author, for example after a dropped connection.
    fn receive_own(&mut self, ctx: &Ctx, peer: &str, role: Role, value: &Value) {
        if !wb::may_draw(ctx.mode, role) || !self.receive_limit.allow(peer, ctx.now) {
            return;
        }
        let Some(part) = wb::parse_own_part(value) else { return };
        if part.part == 0 {
            self.own_lists.remove(peer);
            // Made before a clear applied here: ignored; newer strokes arrive live.
            if self.recent_clears(ctx.now).iter().any(|id| !part.cleared.contains(id)) {
                return;
            }
            self.own_lists.insert(peer.to_owned(), OwnList { part: 0, ids: HashSet::new() });
            self.own_listed.remove(peer);
        } else if self.own_lists.get(peer).is_none_or(|l| l.part != part.part) {
            return;
        }
        let Some(list) = self.own_lists.get_mut(peer) else { return };
        list.part += 1;
        let mut added = 0;
        for stroke in &part.strokes {
            list.ids.insert(stroke.id.clone());
            if self.board.adopt(peer, stroke) {
                added += 1;
            }
        }
        if added > 0 {
            self.activity += 1;
        }
        let list = &self.own_lists[peer];
        if part.done || list.part as usize >= MAX_SNAPSHOT_PARTS {
            let ids = self.own_lists.remove(peer).map(|l| l.ids).unwrap_or_default();
            self.board.prune(peer, &ids);
            self.own_listed.insert(peer.to_owned());
        }
        self.changed();
    }

    // ------------------------------------------------------------------ late join

    /// Called once when this device is admitted. Whoever is first in the room (`needed`
    /// false) has the board; everybody else asks for it once the first channels are open.
    pub fn begin_sync(&mut self, needed: bool, now: i64) {
        self.stop_sync();
        self.asked.clear();
        self.retries.clear();
        self.sync_clears.clear();
        self.complete = !needed;
        self.wanted = needed;
        self.since = now;
        self.opened_at = 0;
        self.loading = needed;
        // After a while the hint goes. The board stays incomplete and is not handed out.
        self.give_up_at = needed.then_some(now + BOARD_GIVE_UP_MS);
    }

    fn cancel_request(&mut self) {
        self.request = None;
        self.retry_at = None;
    }

    /// Stops asking, for example when leaving; whether the board is complete stays as it is.
    fn stop_sync(&mut self) {
        self.cancel_request();
        self.give_up_at = None;
        self.wanted = false;
        self.loading = false;
    }

    fn finish_sync(&mut self) {
        self.stop_sync();
        self.complete = true;
    }

    /// Asks one directly connected participant for the current board, the host first.
    fn request_board(&mut self, ctx: &Ctx, mesh: &mut dyn Mesh) {
        if !self.wanted || self.request.is_some() || ctx.stopped {
            return;
        }
        let mut channels = mesh.open_peers();
        if channels.is_empty() {
            return;
        }
        channels.sort_by(|a, b| a.0.cmp(&b.0));
        // The host's head start counts from the first open channel, not from admission.
        if self.opened_at == 0 {
            self.opened_at = ctx.now;
        }
        let open: Vec<&(String, Role)> =
            channels.iter().filter(|(p, role)| !self.asked.contains(p) && wb::may_share_board(ctx.mode, *role)).collect();
        let mut target = open.iter().find(|(_, role)| *role == Role::Host).map(|(p, _)| p.clone());
        if target.is_none() && !open.is_empty() {
            let wait = self.opened_at + HOST_PREFERENCE_MS - ctx.now;
            if wait > 0 {
                self.retry_at = Some(ctx.now + wait);
                return;
            }
            target = Some(open[0].0.clone());
        }
        let Some(peer) = target else { return };
        let id = uuid::Uuid::new_v4().to_string();
        self.asked.insert(peer.clone());
        if !mesh.send_to(&peer, &json!({ "type": "wb-sync", "id": id })) {
            return self.request_board(ctx, mesh);
        }
        self.request = Some(BoardRequest { peer, id, part: 0, deadline: ctx.now + BOARD_REQUEST_MS });
    }

    /// The snapshot lacks a clear applied here; its sender probably has not received the
    /// clear yet. Ask it again shortly, a limited number of times, then ask someone else.
    fn retry_board(&mut self, ctx: &Ctx, mesh: &mut dyn Mesh, peer: &str) {
        self.cancel_request();
        let tries = self.retries.get(peer).copied().unwrap_or(0) + 1;
        self.retries.insert(peer.to_owned(), tries);
        if tries > BOARD_RETRIES {
            return self.request_board(ctx, mesh);
        }
        self.asked.remove(peer);
        self.retry_at = Some(ctx.now + BOARD_RETRY_MS);
    }

    /// Only a participant with the whole board answers, and only if receivers would accept
    /// its snapshot under the current mode.
    fn answer_board(&mut self, ctx: &Ctx, mesh: &mut dyn Mesh, peer: &str, value: &Value) {
        let Some(request) = wb::parse_sync_request(value) else { return };
        if !self.sync_limit.allow(peer, ctx.now) {
            return;
        }
        if !self.complete || !wb::may_share_board(ctx.mode, ctx.role) {
            return;
        }
        for part in wb::snapshot_parts(&self.board.snapshot(), &self.clear_ids(), &request) {
            if !mesh.send_to(peer, &serde_json::to_value(part).unwrap_or_default()) {
                return;
            }
        }
    }

    /// Accepts only the snapshot this device asked for, from that participant, in order,
    /// validated like live strokes and within the board caps.
    fn receive_board(&mut self, ctx: &Ctx, mesh: &mut dyn Mesh, peer: &str, role: Role, value: &Value) {
        let Some(request) = &self.request else { return };
        if request.peer != peer || !wb::may_share_board(ctx.mode, role) {
            return;
        }
        let Some(part) = wb::parse_snapshot_part(value) else { return };
        if part.request != request.id || part.part != request.part {
            return;
        }
        // Taken before a clear applied here, it could bring cleared strokes back.
        if part.part == 0 && self.sync_clears.iter().any(|id| !part.cleared.contains(id)) {
            return self.retry_board(ctx, mesh, peer);
        }
        for id in &part.cleared {
            self.remember_clear(id, false, ctx.now);
        }
        let vouched = self.vouched(&*mesh, role, part.strokes);
        if self.board.merge(&vouched) > 0 {
            self.activity += 1;
        }
        self.changed();
        let Some(request) = self.request.as_mut() else { return };
        request.part += 1;
        if part.done || request.part as usize >= MAX_SNAPSHOT_PARTS {
            self.finish_sync();
        } else {
            request.deadline = ctx.now + BOARD_REQUEST_MS;
        }
    }

    /// The snapshot strokes this device takes on the sender's word.
    fn vouched(&self, mesh: &dyn Mesh, sender_role: Role, strokes: Vec<SnapshotStroke>) -> Vec<SnapshotStroke> {
        let open: HashSet<String> = mesh.open_peers().into_iter().map(|(p, _)| p).collect();
        strokes
            .into_iter()
            .filter(|s| {
                !mesh.is_revoked(&s.author)
                    // This device knows its own strokes; nobody else speaks for them.
                    && s.author != self.me
                    // Directly connected authors have handed over their strokes themselves.
                    && !(self.own_listed.contains(&s.author) && open.contains(&s.author))
                    // A guest vouches only for participants this device knows as admitted.
                    && (sender_role == Role::Host || mesh.is_known(&s.author))
            })
            .collect()
    }

    // ------------------------------------------------------------------ timers

    /// The next time [`Whiteboard::tick`] has something to do.
    pub fn next_deadline(&self) -> Option<i64> {
        [
            self.drawing.as_ref().and_then(|d| d.flush_at),
            self.outbox_at,
            self.request.as_ref().map(|r| r.deadline),
            self.retry_at,
            self.give_up_at,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Runs whatever is due: sending the newest points, the outbox, snapshot timeouts and
    /// retries, giving up on the snapshot.
    pub fn tick(&mut self, ctx: &Ctx, mesh: &mut dyn Mesh) {
        let now = ctx.now;
        if let Some(mut drawing) = self.drawing.take() {
            if drawing.flush_at.is_some_and(|at| at <= now) {
                self.flush_stroke(ctx, mesh, &mut drawing);
            }
            // Flushing may have stopped drawing (mode); keep only a stroke still in progress.
            if self.drawing.is_none() && ctx.may_draw() {
                self.drawing = Some(drawing);
            }
        }
        if self.outbox_at.is_some_and(|at| at <= now) {
            self.pump(ctx, mesh);
        }
        if self.request.as_ref().is_some_and(|r| r.deadline <= now) {
            self.request = None;
            self.request_board(ctx, mesh);
        }
        if self.retry_at.is_some_and(|at| at <= now) {
            self.retry_at = None;
            self.request_board(ctx, mesh);
        }
        if self.give_up_at.is_some_and(|at| at <= now) {
            self.give_up_at = None;
            self.loading = false;
        }
    }
}

#[cfg(test)]
mod tests;

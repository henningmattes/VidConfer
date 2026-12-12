//! Media loop. A single thread owns the UDP socket and every `Rtc` instance (the structure
//! follows str0m's `chat` example). Frames are forwarded as opaque bytes: the SFU reads only
//! the VP8 keyframe bit from the cleartext prefix (to pick simulcast switch points) and never
//! holds a media key.

use std::collections::{HashMap, VecDeque};
use std::io::ErrorKind;
use std::net::{SocketAddr, UdpSocket};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use str0m::change::{SdpAnswer, SdpPendingOffer};
use str0m::media::{
    Direction, KeyframeRequest, KeyframeRequestKind, MediaData, MediaKind, MediaTime, Mid, Rid,
};
use str0m::net::{Protocol, Receive};
use str0m::{Event, IceConnectionState, Input, Output, Rtc};

use crate::inspect::Inspector;

pub type ClientId = u64;

/// Simulcast layer a new subscription starts with.
pub const DEFAULT_RID: &str = "l";
/// Minimum distance between two keyframe requests to one publisher stream.
const KEYFRAME_THROTTLE: Duration = Duration::from_millis(300);
/// Maximum participants per room in this prototype.
pub const MAX_ROOM_SIZE: usize = 32;

/// Messages from the signalling threads to the media loop.
pub enum Command {
    Join {
        id: ClientId,
        room: String,
        rtc: Box<Rtc>,
        ws: Sender<String>,
    },
    Answer {
        id: ClientId,
        answer: SdpAnswer,
    },
    Layer {
        id: ClientId,
        publisher: ClientId,
        rid: String,
    },
    Leave {
        id: ClientId,
    },
}

/// State shared with the HTTP thread for the debug endpoints.
pub struct Shared {
    pub inspector: Option<Mutex<Inspector>>,
    pub stats: Mutex<Value>,
}

#[derive(Default)]
struct Counters {
    frames_in: u64,
    bytes_in: u64,
    frames_out: u64,
    bytes_out: u64,
    keyframe_requests: u64,
    layer_switches: u64,
    udp_in: u64,
    udp_out: u64,
    loops: u64,
}

pub fn run(socket: UdpSocket, public: SocketAddr, rx: Receiver<Command>, shared: Arc<Shared>) {
    let mut clients: Vec<Client> = vec![];
    let mut queue: VecDeque<Propagated> = VecDeque::new();
    let mut buf = vec![0u8; 2000];
    let mut counters = Counters::default();
    let mut next_stats = Instant::now();

    loop {
        counters.loops += 1;

        clients.retain(|c| {
            let alive = c.rtc.is_alive();
            if !alive {
                info!("client {} left room {}", c.id, c.room);
                let _ = c.ws.send(json!({ "type": "closed" }).to_string());
            }
            alive
        });

        loop {
            match rx.try_recv() {
                Ok(cmd) => handle_command(cmd, &mut clients, &mut counters),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }

        // Drive only clients that need it: a due timer, or new input/output since the last
        // poll ("dirty"). Polling every client after every datagram made the loop grow with
        // clients x packets.
        let now = Instant::now();
        let mut timeout = now + Duration::from_millis(50);
        for client in clients.iter_mut() {
            if now >= client.next_timeout {
                client.handle_input(Input::Timeout(now));
            }
            if client.dirty {
                client.dirty = false;
                client.next_timeout =
                    poll_until_timeout(client, &mut queue, &socket, &shared, &mut counters);
            }
            timeout = timeout.min(client.next_timeout);
        }

        if !queue.is_empty() {
            while let Some(p) = queue.pop_front() {
                propagate(p, &mut clients, &mut counters);
            }
            continue;
        }

        let wait = timeout
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1));
        socket
            .set_read_timeout(Some(wait))
            .expect("set UDP read timeout");

        if recv_one(&socket, &mut buf, public, &mut clients, &mut counters) {
            // Drain what else is queued without blocking, so one loop iteration handles a
            // burst instead of re-polling every client per datagram.
            socket.set_nonblocking(true).expect("set nonblocking");
            for _ in 0..64 {
                if !recv_one(&socket, &mut buf, public, &mut clients, &mut counters) {
                    break;
                }
            }
            socket.set_nonblocking(false).expect("set blocking");
        }

        let now = Instant::now();
        if now >= next_stats {
            next_stats = now + Duration::from_secs(1);
            publish_stats(&clients, &counters, &shared);
        }
    }
}

fn publish_stats(clients: &[Client], c: &Counters, shared: &Shared) {
    let mut rooms: HashMap<&str, usize> = HashMap::new();
    for client in clients {
        *rooms.entry(&client.room).or_default() += 1;
    }
    let v = json!({
        "pid": std::process::id(),
        "clients": clients.len(),
        "rooms": rooms,
        "framesIn": c.frames_in,
        "bytesIn": c.bytes_in,
        "framesOut": c.frames_out,
        "bytesOut": c.bytes_out,
        "udpIn": c.udp_in,
        "udpOut": c.udp_out,
        "keyframeRequests": c.keyframe_requests,
        "layerSwitches": c.layer_switches,
        "loops": c.loops,
    });
    *shared.stats.lock().unwrap() = v;
}

/// Receives one datagram and hands it to the client whose ICE/DTLS state accepts it.
/// Returns false when nothing was read.
fn recv_one(
    socket: &UdpSocket,
    buf: &mut Vec<u8>,
    public: SocketAddr,
    clients: &mut [Client],
    counters: &mut Counters,
) -> bool {
    buf.resize(2000, 0);
    let (n, source) = match socket.recv_from(buf) {
        Ok(v) => v,
        Err(e) => {
            match e.kind() {
                ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted => {}
                // Windows reports ICMP port unreachable of an earlier send as ConnectionReset
                // on the next receive. Not fatal for a shared server socket.
                ErrorKind::ConnectionReset => return true,
                _ => warn!("UDP receive failed: {e}"),
            }
            return false;
        }
    };
    counters.udp_in += 1;
    let Ok(contents) = buf[..n].try_into() else {
        return true;
    };
    let input = Input::Receive(
        Instant::now(),
        Receive {
            proto: Protocol::Udp,
            source,
            destination: public,
            contents,
        },
    );
    if let Some(client) = clients.iter_mut().find(|c| c.rtc.accepts(&input)) {
        client.handle_input(input);
    } else {
        // Common right after a join: the browser's first STUN request can arrive before the
        // Rtc instance reached this thread. ICE retransmits.
        trace!("no client accepts datagram from {source}");
    }
    true
}

fn handle_command(cmd: Command, clients: &mut Vec<Client>, counters: &mut Counters) {
    match cmd {
        Command::Join { id, room, rtc, ws } => {
            let in_room = clients.iter().filter(|c| *c.room == *room).count();
            if in_room >= MAX_ROOM_SIZE {
                warn!("room {room} full, rejecting client {id}");
                let _ = ws.send(json!({ "type": "error", "reason": "room full" }).to_string());
                return;
            }
            let mut client = Client::new(id, room, *rtc, ws);
            let existing: Vec<Weak<TrackIn>> = clients
                .iter()
                .filter(|c| c.room == client.room)
                .flat_map(|c| c.tracks_in.iter())
                .map(|t| Arc::downgrade(&t.id))
                .collect();
            for track in existing {
                client.handle_track_open(track);
            }
            info!("client {id} joined room {} ({} present)", client.room, in_room);
            clients.push(client);
        }
        Command::Answer { id, answer } => {
            if let Some(c) = clients.iter_mut().find(|c| c.id == id) {
                c.handle_answer(answer);
            }
        }
        Command::Layer { id, publisher, rid } => {
            let rid = Rid::from(rid.as_str());
            let mut requests = vec![];
            if let Some(c) = clients.iter_mut().find(|c| c.id == id) {
                requests = c.select_layer(publisher, rid);
            }
            for (mid, rid) in requests {
                if let Some(p) = clients.iter_mut().find(|c| c.id == publisher) {
                    if p.request_keyframe_throttled(mid, rid, KeyframeRequestKind::Fir) {
                        counters.keyframe_requests += 1;
                    }
                }
            }
        }
        Command::Leave { id } => {
            if let Some(c) = clients.iter_mut().find(|c| c.id == id) {
                c.rtc.disconnect();
                c.dirty = true;
            }
        }
    }
}

fn poll_until_timeout(
    client: &mut Client,
    queue: &mut VecDeque<Propagated>,
    socket: &UdpSocket,
    shared: &Shared,
    counters: &mut Counters,
) -> Instant {
    loop {
        if !client.rtc.is_alive() {
            return Instant::now();
        }
        match client.poll_output(socket, shared, counters) {
            Propagated::Timeout(t) => return t,
            Propagated::Noop => {}
            p => queue.push_back(p),
        }
    }
}

fn propagate(p: Propagated, clients: &mut [Client], counters: &mut Counters) {
    match p {
        Propagated::TrackOpen(origin, room, track_in) => {
            for c in clients.iter_mut() {
                if c.id != origin && c.room == room {
                    c.handle_track_open(track_in.clone());
                }
            }
        }
        Propagated::MediaData(origin, room, data) => {
            let mut needs: Vec<(Mid, Option<Rid>)> = vec![];
            for c in clients.iter_mut() {
                if c.id != origin && c.room == room {
                    if let Some(n) = c.handle_media_data_out(origin, &data, counters) {
                        needs.push(n);
                    }
                }
            }
            needs.dedup();
            if !needs.is_empty() {
                if let Some(p) = clients.iter_mut().find(|c| c.id == origin) {
                    for (mid, rid) in needs {
                        if p.request_keyframe_throttled(mid, rid, KeyframeRequestKind::Pli) {
                            counters.keyframe_requests += 1;
                        }
                    }
                }
            }
        }
        Propagated::KeyframeRequest {
            origin,
            mid,
            rid,
            kind,
        } => {
            if let Some(p) = clients.iter_mut().find(|c| c.id == origin) {
                if p.request_keyframe_throttled(mid, rid, kind) {
                    counters.keyframe_requests += 1;
                }
            }
        }
        Propagated::Noop | Propagated::Timeout(_) => {}
    }
}

/// An incoming (published) m-line of one client.
#[derive(Debug)]
struct TrackIn {
    origin: ClientId,
    mid: Mid,
    kind: MediaKind,
    /// Simulcast layers announced by the publisher, empty without simulcast.
    rids: Vec<Rid>,
}

#[derive(Debug)]
struct TrackInEntry {
    id: Arc<TrackIn>,
    last_keyframe_request: HashMap<Option<Rid>, Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrackOutState {
    ToOpen,
    Negotiating(Mid),
    Open(Mid),
    ToStop(Mid),
    NegotiatingStop(Mid),
}

/// Simulcast layer selection and RTP time continuity for one outgoing video track.
#[derive(Debug, Default)]
struct LayerSel {
    wanted: Option<Rid>,
    current: Option<Rid>,
    ts_offset: i64,
    last_out: Option<(u64, Instant)>,
}

enum LayerDecision {
    Forward { switched: bool },
    /// Forward (old layer) but ask the publisher for a keyframe on the wanted layer.
    ForwardAndRequest(Rid),
    DropAndRequest(Rid),
    Drop,
}

impl LayerSel {
    fn decide(&mut self, rid: Rid, keyframe: bool) -> LayerDecision {
        let Some(wanted) = self.wanted else {
            return LayerDecision::Drop;
        };
        if self.current == Some(rid) {
            if rid == wanted {
                return LayerDecision::Forward { switched: false };
            }
            return LayerDecision::ForwardAndRequest(wanted);
        }
        if rid == wanted {
            if keyframe {
                let switched = self.current.is_some();
                self.current = Some(rid);
                return LayerDecision::Forward { switched };
            }
            return LayerDecision::DropAndRequest(wanted);
        }
        LayerDecision::Drop
    }

    /// Maps the incoming RTP time to the outgoing one. Simulcast layers have independent
    /// RTP time bases, so after a switch the offset is chosen to continue the outgoing
    /// timeline by the wall-clock gap since the last forwarded frame.
    fn map_time(&mut self, t: MediaTime, now: Instant, switched: bool) -> MediaTime {
        let freq = t.frequency();
        let n = t.numer() as i64;
        if switched {
            if let Some((last, at)) = self.last_out {
                let gap = now.saturating_duration_since(at).as_secs_f64() * f64::from(freq.get());
                self.ts_offset = last as i64 + (gap as i64).max(1) - n;
            }
        }
        let out = (n + self.ts_offset).max(0) as u64;
        self.last_out = Some((out, now));
        MediaTime::new(out, freq)
    }
}

#[derive(Debug)]
struct TrackOut {
    track_in: Weak<TrackIn>,
    state: TrackOutState,
    sel: LayerSel,
}

impl TrackOut {
    fn mid(&self) -> Option<Mid> {
        match self.state {
            TrackOutState::ToOpen => None,
            TrackOutState::Negotiating(m)
            | TrackOutState::Open(m)
            | TrackOutState::ToStop(m)
            | TrackOutState::NegotiatingStop(m) => Some(m),
        }
    }
}

struct Client {
    id: ClientId,
    room: Arc<str>,
    rtc: Rtc,
    ws: Sender<String>,
    connected: bool,
    pending: Option<SdpPendingOffer>,
    tracks_in: Vec<TrackInEntry>,
    tracks_out: Vec<TrackOut>,
    /// Requested simulcast layer per publisher.
    layer_pref: HashMap<ClientId, Rid>,
    /// Deadline str0m reported at the last poll.
    next_timeout: Instant,
    /// Input was handled or media written since the last poll: poll before sleeping.
    dirty: bool,
}

/// Events propagated between clients.
enum Propagated {
    Noop,
    Timeout(Instant),
    TrackOpen(ClientId, Arc<str>, Weak<TrackIn>),
    MediaData(ClientId, Arc<str>, MediaData),
    KeyframeRequest {
        origin: ClientId,
        mid: Mid,
        rid: Option<Rid>,
        kind: KeyframeRequestKind,
    },
}

impl Client {
    fn new(id: ClientId, room: String, rtc: Rtc, ws: Sender<String>) -> Client {
        Client {
            id,
            room: room.into(),
            rtc,
            ws,
            connected: false,
            pending: None,
            tracks_in: vec![],
            tracks_out: vec![],
            layer_pref: HashMap::new(),
            next_timeout: Instant::now(),
            dirty: true,
        }
    }

    fn handle_input(&mut self, input: Input) {
        if !self.rtc.is_alive() {
            return;
        }
        self.dirty = true;
        if let Err(e) = self.rtc.handle_input(input) {
            warn!("client {} disconnected: {e:?}", self.id);
            self.rtc.disconnect();
        }
    }

    fn send_ws(&self, v: Value) {
        let _ = self.ws.send(v.to_string());
    }

    fn poll_output(
        &mut self,
        socket: &UdpSocket,
        shared: &Shared,
        counters: &mut Counters,
    ) -> Propagated {
        if !self.rtc.is_alive() {
            return Propagated::Noop;
        }
        if self.negotiate_if_needed() {
            return Propagated::Noop;
        }
        match self.rtc.poll_output() {
            Ok(Output::Transmit(t)) => {
                counters.udp_out += 1;
                if let Err(e) = socket.send_to(&t.contents, t.destination) {
                    debug!("UDP send to {} failed: {e}", t.destination);
                }
                Propagated::Noop
            }
            Ok(Output::Timeout(t)) => Propagated::Timeout(t),
            Ok(Output::Event(e)) => self.handle_event(e, shared, counters),
            Err(e) => {
                warn!("client {} poll_output failed: {e:?}", self.id);
                self.rtc.disconnect();
                Propagated::Noop
            }
        }
    }

    fn handle_event(&mut self, e: Event, shared: &Shared, counters: &mut Counters) -> Propagated {
        match e {
            Event::Connected => {
                self.connected = true;
                info!("client {} connected", self.id);
                Propagated::Noop
            }
            Event::IceConnectionStateChange(s) => {
                if s == IceConnectionState::Disconnected {
                    // A production SFU would allow an ICE restart here.
                    self.rtc.disconnect();
                }
                Propagated::Noop
            }
            Event::MediaAdded(m) => {
                if m.direction != Direction::RecvOnly {
                    // Our own SendOnly m-lines towards this subscriber.
                    return Propagated::Noop;
                }
                let rids = m
                    .simulcast
                    .map(|s| {
                        let layers = if s.send.is_empty() { s.recv } else { s.send };
                        layers.into_iter().map(|l| l.rid).collect()
                    })
                    .unwrap_or_default();
                info!(
                    "client {} publishes {:?} mid={} rids={:?}",
                    self.id, m.kind, m.mid, rids
                );
                let entry = TrackInEntry {
                    id: Arc::new(TrackIn {
                        origin: self.id,
                        mid: m.mid,
                        kind: m.kind,
                        rids,
                    }),
                    last_keyframe_request: HashMap::new(),
                };
                let weak = Arc::downgrade(&entry.id);
                self.tracks_in.push(entry);
                Propagated::TrackOpen(self.id, self.room.clone(), weak)
            }
            Event::MediaData(data) => {
                let Some(kind) = self
                    .tracks_in
                    .iter()
                    .find(|t| t.id.mid == data.mid)
                    .map(|t| t.id.kind)
                else {
                    return Propagated::Noop;
                };
                counters.frames_in += 1;
                counters.bytes_in += data.data.len() as u64;
                if let Some(inspector) = &shared.inspector {
                    inspector.lock().unwrap().observe(self.id, kind, &data);
                }
                if !data.contiguous && kind == MediaKind::Video {
                    self.request_keyframe_throttled(data.mid, data.rid, KeyframeRequestKind::Fir);
                }
                Propagated::MediaData(self.id, self.room.clone(), data)
            }
            Event::KeyframeRequest(req) => self.handle_incoming_keyframe_req(req),
            _ => Propagated::Noop,
        }
    }

    /// Returns true if a request was actually sent.
    fn request_keyframe_throttled(
        &mut self,
        mid: Mid,
        rid: Option<Rid>,
        kind: KeyframeRequestKind,
    ) -> bool {
        let Some(entry) = self.tracks_in.iter_mut().find(|t| t.id.mid == mid) else {
            return false;
        };
        let now = Instant::now();
        if entry
            .last_keyframe_request
            .get(&rid)
            .is_some_and(|t| now.duration_since(*t) < KEYFRAME_THROTTLE)
        {
            return false;
        }
        let Some(mut writer) = self.rtc.writer(mid) else {
            return false;
        };
        if let Err(e) = writer.request_keyframe(rid, kind) {
            debug!("keyframe request {mid} {rid:?} failed: {e:?}");
            return false;
        }
        entry.last_keyframe_request.insert(rid, now);
        self.dirty = true;
        true
    }

    fn handle_incoming_keyframe_req(&self, req: KeyframeRequest) -> Propagated {
        let Some(track_out) = self.tracks_out.iter().find(|t| t.mid() == Some(req.mid)) else {
            return Propagated::Noop;
        };
        let Some(track_in) = track_out.track_in.upgrade() else {
            return Propagated::Noop;
        };
        let rid = if track_in.rids.is_empty() {
            None
        } else {
            track_out.sel.current.or(track_out.sel.wanted)
        };
        Propagated::KeyframeRequest {
            origin: track_in.origin,
            mid: track_in.mid,
            rid,
            kind: req.kind,
        }
    }

    fn default_layer(&self, track_in: &TrackIn) -> Option<Rid> {
        if track_in.rids.is_empty() {
            return None;
        }
        if let Some(pref) = self.layer_pref.get(&track_in.origin) {
            if track_in.rids.contains(pref) {
                return Some(*pref);
            }
        }
        let default = Rid::from(DEFAULT_RID);
        if track_in.rids.contains(&default) {
            Some(default)
        } else {
            track_in.rids.first().copied()
        }
    }

    fn handle_track_open(&mut self, track_in: Weak<TrackIn>) {
        self.dirty = true;
        let wanted = track_in.upgrade().and_then(|t| self.default_layer(&t));
        self.tracks_out.push(TrackOut {
            track_in,
            state: TrackOutState::ToOpen,
            sel: LayerSel {
                wanted,
                ..Default::default()
            },
        });
    }

    /// Selects a simulcast layer of one publisher. Returns the publisher streams that need a
    /// keyframe so the switch can happen.
    fn select_layer(&mut self, publisher: ClientId, rid: Rid) -> Vec<(Mid, Option<Rid>)> {
        self.layer_pref.insert(publisher, rid);
        let mut requests = vec![];
        for t in &mut self.tracks_out {
            let Some(ti) = t.track_in.upgrade() else {
                continue;
            };
            if ti.origin == publisher && ti.kind == MediaKind::Video && ti.rids.contains(&rid) {
                t.sel.wanted = Some(rid);
                if t.sel.current != Some(rid) {
                    requests.push((ti.mid, Some(rid)));
                }
            }
        }
        info!("client {} selects layer {rid} of publisher {publisher}", self.id);
        requests
    }

    /// Forwards one frame of another client to this subscriber. Returns a keyframe need
    /// `(publisher mid, rid)` for the origin client.
    fn handle_media_data_out(
        &mut self,
        origin: ClientId,
        data: &MediaData,
        counters: &mut Counters,
    ) -> Option<(Mid, Option<Rid>)> {
        let t = self.tracks_out.iter_mut().find(|o| {
            matches!(o.state, TrackOutState::Open(_))
                && o.track_in
                    .upgrade()
                    .is_some_and(|i| i.origin == origin && i.mid == data.mid)
        })?;
        let TrackOutState::Open(mid) = t.state else {
            return None;
        };

        let mut need = None;
        let mut switched = false;
        if let Some(rid) = data.rid {
            match t.sel.decide(rid, data.is_keyframe()) {
                LayerDecision::Forward { switched: s } => {
                    switched = s;
                    if s {
                        counters.layer_switches += 1;
                        let _ = self.ws.send(
                            json!({ "type": "layer", "publisher": origin, "rid": rid.to_string() })
                                .to_string(),
                        );
                    }
                }
                LayerDecision::ForwardAndRequest(w) => need = Some((data.mid, Some(w))),
                LayerDecision::DropAndRequest(w) => return Some((data.mid, Some(w))),
                LayerDecision::Drop => return None,
            }
        }

        let time = if data.rid.is_some() {
            t.sel.map_time(data.time, data.network_time, switched)
        } else {
            data.time
        };

        let writer = self.rtc.writer(mid)?;
        let pt = writer.match_params(data.params)?;
        self.dirty = true;
        if let Err(e) = writer.write(pt, data.network_time, time, data.data.clone()) {
            warn!("client {} write failed: {e:?}", self.id);
            self.rtc.disconnect();
            return None;
        }
        counters.frames_out += 1;
        counters.bytes_out += data.data.len() as u64;
        need
    }

    /// Server-initiated renegotiation adding/removing outgoing m-lines (via WebSocket).
    fn negotiate_if_needed(&mut self) -> bool {
        if !self.connected || self.pending.is_some() {
            return false;
        }
        for track in &mut self.tracks_out {
            if let TrackOutState::Open(m) = track.state {
                if track.track_in.upgrade().is_none() {
                    track.state = TrackOutState::ToStop(m);
                }
            }
        }
        self.tracks_out
            .retain(|t| !(t.state == TrackOutState::ToOpen && t.track_in.strong_count() == 0));

        let mut change = self.rtc.sdp_api();
        for track in &mut self.tracks_out {
            match track.state {
                TrackOutState::ToOpen => {
                    if let Some(ti) = track.track_in.upgrade() {
                        // The msid stream id names the publisher, so the browser can map
                        // the remote track to a participant (and request its layers).
                        let stream_id = format!("p{}", ti.origin);
                        let kind = if ti.kind == MediaKind::Audio { "a" } else { "v" };
                        let track_id = format!("p{}{kind}{}", ti.origin, ti.mid);
                        let mid = change.add_media(
                            ti.kind,
                            Direction::SendOnly,
                            Some(stream_id),
                            Some(track_id),
                            None,
                        );
                        track.state = TrackOutState::Negotiating(mid);
                    }
                }
                TrackOutState::ToStop(m) => {
                    change.stop_media(m);
                    track.state = TrackOutState::NegotiatingStop(m);
                }
                _ => {}
            }
        }
        if !change.has_changes() {
            return false;
        }
        let Some((offer, pending)) = change.apply() else {
            return false;
        };
        self.send_ws(serde_json::to_value(&offer).expect("offer serializes"));
        self.pending = Some(pending);
        true
    }

    fn handle_answer(&mut self, answer: SdpAnswer) {
        self.dirty = true;
        let Some(pending) = self.pending.take() else {
            warn!("client {} sent an unexpected answer", self.id);
            return;
        };
        if let Err(e) = self.rtc.sdp_api().accept_answer(pending, answer) {
            warn!("client {} answer rejected: {e:?}", self.id);
            self.rtc.disconnect();
            return;
        }
        for track in &mut self.tracks_out {
            if let TrackOutState::Negotiating(m) = track.state {
                track.state = TrackOutState::Open(m);
            }
        }
        self.tracks_out
            .retain(|t| !matches!(t.state, TrackOutState::NegotiatingStop(_)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layer_switch_waits_for_keyframe_and_keeps_time_monotonic() {
        let l = Rid::from("l");
        let h = Rid::from("h");
        let mut sel = LayerSel {
            wanted: Some(l),
            ..Default::default()
        };
        // Initial: only a keyframe on the wanted layer starts forwarding.
        assert!(matches!(sel.decide(l, false), LayerDecision::DropAndRequest(r) if r == l));
        assert!(matches!(sel.decide(h, true), LayerDecision::Drop));
        assert!(matches!(sel.decide(l, true), LayerDecision::Forward { switched: false }));

        let t0 = Instant::now();
        let f = str0m::media::Frequency::NINETY_KHZ;
        let out1 = sel.map_time(MediaTime::new(1_000_000, f), t0, false);
        assert_eq!(out1.numer(), 1_000_000);

        // Request the high layer: keep forwarding low until a high keyframe arrives.
        sel.wanted = Some(h);
        assert!(matches!(sel.decide(l, false), LayerDecision::ForwardAndRequest(r) if r == h));
        assert!(matches!(sel.decide(h, false), LayerDecision::DropAndRequest(r) if r == h));
        assert!(matches!(sel.decide(h, true), LayerDecision::Forward { switched: true }));
        assert!(matches!(sel.decide(l, false), LayerDecision::Drop));

        // The high layer has an unrelated time base; output continues after out1.
        let t1 = t0 + Duration::from_millis(33);
        let out2 = sel.map_time(MediaTime::new(5, f), t1, true);
        assert!(out2.numer() > out1.numer());
        assert!(out2.numer() - out1.numer() < 90_000 / 10);
        let out3 = sel.map_time(MediaTime::new(5 + 3000, f), t1 + Duration::from_millis(33), false);
        assert_eq!(out3.numer() - out2.numer(), 3000);
    }
}

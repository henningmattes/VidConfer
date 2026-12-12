//! Media loop. A single thread owns the UDP socket and every `Rtc` instance (the structure
//! follows str0m's `chat` example). Frames are forwarded as opaque bytes: the SFU reads only
//! the VP8 keyframe bit from the cleartext prefix (to pick simulcast switch points) and never
//! holds a media key.
//!
//! The control connection thread turns each Node message into a [`Command`]; events for Node
//! go back as JSON text through the `Sender` of the active control connection.

use std::collections::{HashMap, VecDeque};
use std::io::ErrorKind;
use std::net::{SocketAddr, UdpSocket};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use str0m::change::{SdpAnswer, SdpOffer, SdpPendingOffer};
use str0m::media::{
    Direction, KeyframeRequest, KeyframeRequestKind, MediaData, MediaKind, MediaTime, Mid, Rid,
};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc};

use crate::control::{self, CloseReason};
use crate::ingress::IngressLimiter;
use crate::inspect::Inspector;
use crate::registry::{Closed, Registry};

pub type ClientId = u64;

/// Simulcast layer a new subscription starts with.
pub const DEFAULT_RID: &str = "l";
/// Minimum distance between two keyframe requests to one publisher stream.
const KEYFRAME_THROTTLE: Duration = Duration::from_millis(300);
/// A session that is not connected (ICE + DTLS) this long after its join is closed (`failed`).
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// An SFU renegotiation offer not answered this long closes the session (`failed`).
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(20);
/// Longest sleep of the loop, which bounds how long a command (kick!) waits when idle.
const MAX_WAIT: Duration = Duration::from_millis(20);
/// DTLS datagrams that arrive before our side of the ICE check succeeded are held this long
/// (see `Sfu::recv_one`), at most `EARLY_DTLS_MAX` of them in total.
const EARLY_DTLS_TTL: Duration = Duration::from_secs(2);
const EARLY_DTLS_MAX: usize = 64;

/// Messages to the media loop. Every command except `Attach` carries the control connection
/// it came from; commands of a connection that is no longer the active one are ignored.
pub enum Command {
    /// A newly authenticated control connection takes over.
    Attach {
        conn: u64,
        events: Sender<String>,
    },
    /// A control connection ended.
    Detach {
        conn: u64,
    },
    Node {
        conn: u64,
        cmd: NodeCommand,
    },
}

pub enum NodeCommand {
    Join {
        session: String,
        room: String,
        peer: String,
        max_room_size: Option<usize>,
        rtc: Box<Rtc>,
        answer: String,
    },
    /// Close this session with `rejected` (or report the refused join).
    Reject {
        session: String,
    },
    Answer {
        session: String,
        answer: SdpAnswer,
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

/// Validates a client's offer and creates its `Rtc`. Runs on the control thread so that
/// DTLS certificate generation and SDP work stay off the media thread.
pub fn prepare_join(
    sdp: &str,
    public: SocketAddr,
    now: Instant,
) -> Result<(Rtc, String), &'static str> {
    control::validate_offer(sdp)?;
    let offer = SdpOffer::from_sdp_string(sdp).map_err(|_| "unparsable offer")?;
    let mut rtc = Rtc::builder()
        .clear_codecs()
        .enable_opus(true, false)
        .enable_vp8(true)
        .build(now);
    let candidate = Candidate::host(public, "udp").map_err(|_| "bad candidate")?;
    rtc.add_local_candidate(candidate);
    let answer = rtc
        .sdp_api()
        .accept_offer(offer)
        .map_err(|_| "offer rejected")?;
    Ok((rtc, answer.to_sdp_string()))
}

/// State shared with the HTTP thread for the debug endpoints.
pub struct Shared {
    pub inspector: Option<Mutex<Inspector>>,
    pub stats: Mutex<Value>,
}

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_sessions: usize,
    pub max_room_size: usize,
    pub max_ingress_kbps: u64,
}

#[derive(Default)]
struct Counters {
    frames_in: u64,
    bytes_in: u64,
    frames_out: u64,
    bytes_out: u64,
    frames_dropped_ingress: u64,
    early_dtls: u64,
    keyframe_requests: u64,
    layer_switches: u64,
    udp_in: u64,
    udp_out: u64,
    loops: u64,
}

pub fn run(
    socket: UdpSocket,
    public: SocketAddr,
    rx: Receiver<Command>,
    shared: Arc<Shared>,
    limits: Limits,
) {
    let mut sfu = Sfu::new(limits, shared);
    let mut buf = vec![0u8; 2000];
    let mut next_tick = Instant::now();

    loop {
        sfu.counters.loops += 1;
        sfu.close_dead();

        loop {
            match rx.try_recv() {
                Ok(cmd) => sfu.handle_command(cmd, Instant::now()),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }

        let timeout = sfu.poll_clients(&socket);
        if sfu.propagate_queue() {
            continue;
        }

        let wait = timeout
            .min(Instant::now() + MAX_WAIT)
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1));
        socket
            .set_read_timeout(Some(wait))
            .expect("set UDP read timeout");

        if sfu.recv_one(&socket, &mut buf, public) {
            // Drain what else is queued without blocking, so one loop iteration handles a
            // burst instead of re-polling every client per datagram.
            socket.set_nonblocking(true).expect("set nonblocking");
            for _ in 0..64 {
                if !sfu.recv_one(&socket, &mut buf, public) {
                    break;
                }
            }
            socket.set_nonblocking(false).expect("set blocking");
        }
        sfu.retry_early_dtls(public, Instant::now());

        let now = Instant::now();
        if now >= next_tick {
            next_tick = now + Duration::from_secs(1);
            sfu.tick(now);
            sfu.publish_stats();
        }
    }
}

/// Everything the media thread owns except the socket.
pub struct Sfu {
    reg: Registry<Client>,
    /// The active control connection and its event channel.
    sink: Option<(u64, Sender<String>)>,
    next_id: ClientId,
    max_ingress_kbps: u64,
    counters: Counters,
    shared: Arc<Shared>,
    queue: VecDeque<Propagated>,
    /// Early DTLS datagrams: (received, source, bytes).
    early_dtls: VecDeque<(Instant, SocketAddr, Vec<u8>)>,
}

impl Sfu {
    pub fn new(limits: Limits, shared: Arc<Shared>) -> Sfu {
        Sfu {
            reg: Registry::new(limits.max_sessions, limits.max_room_size),
            sink: None,
            next_id: 1,
            max_ingress_kbps: limits.max_ingress_kbps,
            counters: Counters::default(),
            shared,
            queue: VecDeque::new(),
            early_dtls: VecDeque::new(),
        }
    }

    fn emit(&self, v: Value) {
        if let Some((_, tx)) = &self.sink {
            let _ = tx.send(v.to_string());
        }
    }

    /// Reports a closed session to the control connection it belongs to.
    fn report_closed(&self, c: Closed<Client>) {
        let msg = json!({ "type": "closed", "session": &*c.sid, "reason": c.reason.as_str() });
        match &c.value {
            Some(client) => {
                info!("session {} closed: {}", c.sid, c.reason.as_str());
                let _ = client.events.send(msg.to_string());
            }
            None => {
                info!("session {} refused: {}", c.sid, c.reason.as_str());
                self.emit(msg);
            }
        }
        // Dropping the client drops its Rtc and its published tracks: subscribers stop
        // getting its frames at once and remove the m-lines at their next negotiation.
    }

    fn report_all(&self, closed: Vec<Closed<Client>>) {
        for c in closed {
            self.report_closed(c);
        }
    }

    fn close_dead(&mut self) {
        let closed = self.reg.close_where(|e| {
            (!e.value.rtc.is_alive()).then(|| e.value.close_reason.unwrap_or(CloseReason::Failed))
        });
        self.report_all(closed);
    }

    pub fn handle_command(&mut self, cmd: Command, now: Instant) {
        match cmd {
            Command::Attach { conn, events } => {
                let closed = self.reg.close_other_conns(conn);
                if !closed.is_empty() {
                    warn!(
                        "control connection replaced: closed {} sessions of the previous one",
                        closed.len()
                    );
                }
                self.report_all(closed);
                // Dropping the previous sender ends the previous connection's writer.
                self.sink = Some((conn, events));
                info!("control connection {conn} active");
            }
            Command::Detach { conn } => {
                if self.sink.as_ref().is_some_and(|(c, _)| *c == conn) {
                    self.sink = None;
                    let closed = self.reg.close_conn(conn);
                    warn!(
                        "control connection {conn} lost: closed {} sessions",
                        closed.len()
                    );
                    self.report_all(closed);
                }
            }
            Command::Node { conn, cmd } => {
                if !self.sink.as_ref().is_some_and(|(c, _)| *c == conn) {
                    debug!("ignoring a command of inactive control connection {conn}");
                    return;
                }
                self.handle_node(conn, cmd, now);
            }
        }
    }

    fn handle_node(&mut self, conn: u64, cmd: NodeCommand, now: Instant) {
        match cmd {
            NodeCommand::Join {
                session,
                room,
                peer,
                max_room_size,
                rtc,
                answer,
            } => {
                let Some((_, events)) = &self.sink else {
                    return;
                };
                let id = self.next_id;
                self.next_id += 1;
                let client = Client::new(
                    id,
                    &session,
                    &room,
                    &peer,
                    *rtc,
                    events.clone(),
                    IngressLimiter::new(self.max_ingress_kbps, now),
                    now,
                );
                let (closed, admitted) =
                    self.reg
                        .join(conn, &session, &room, &peer, max_room_size, client);
                self.report_all(closed);
                if !admitted {
                    return;
                }
                self.emit(json!({ "type": "answer", "session": session, "sdp": answer }));
                // Existing publishers of the room whose tracks already carry media.
                let existing: Vec<Weak<TrackIn>> = self
                    .reg
                    .iter()
                    .filter(|e| *e.room == *room && *e.sid != *session)
                    .flat_map(|e| e.value.tracks_in.iter())
                    .filter(|t| t.announced)
                    .map(|t| Arc::downgrade(&t.id))
                    .collect();
                let present = self.reg.room_len(&room);
                if let Some(e) = self.reg.get_mut(&session) {
                    for track in existing {
                        e.value.handle_track_open(track);
                    }
                }
                info!("session {session} joined room {room} ({present} present)");
            }
            NodeCommand::Reject { session } => {
                match self.reg.close_sid(&session, CloseReason::Rejected) {
                    Some(c) => self.report_closed(c),
                    None => {
                        info!("session {session} refused: rejected");
                        self.emit(
                            json!({ "type": "closed", "session": session, "reason": "rejected" }),
                        );
                    }
                }
            }
            NodeCommand::Answer { session, answer } => {
                let Some(e) = self.reg.get_mut(&session) else {
                    return;
                };
                if e.value.handle_answer(answer).is_err()
                    && let Some(c) = self.reg.close_sid(&session, CloseReason::Rejected)
                {
                    self.report_closed(c);
                }
            }
            NodeCommand::Layer {
                session,
                publisher,
                rid,
            } => {
                let Some(e) = self.reg.get_mut(&session) else {
                    return;
                };
                let room = e.room.clone();
                let requests = e.value.select_layer(&publisher, Rid::from(rid));
                if let Some(p) = self.reg.find_peer_mut(&room, &publisher) {
                    for (mid, rid) in requests {
                        if p.value
                            .request_keyframe_throttled(mid, rid, KeyframeRequestKind::Fir)
                        {
                            self.counters.keyframe_requests += 1;
                        }
                    }
                }
            }
            NodeCommand::Leave { session } => {
                if let Some(c) = self.reg.close_sid(&session, CloseReason::Left) {
                    self.report_closed(c);
                }
            }
            NodeCommand::Kick { room, peer } => {
                let closed = self.reg.kick(&room, &peer);
                self.report_all(closed);
            }
            NodeCommand::CloseRoom { room } => {
                let closed = self.reg.close_room(&room);
                self.report_all(closed);
            }
        }
    }

    /// Drives the clients that need it (a due timer, or new input/output since the last poll)
    /// and returns the earliest next deadline. Polling every client after every datagram
    /// made the loop grow with clients x packets.
    fn poll_clients(&mut self, socket: &UdpSocket) -> Instant {
        let now = Instant::now();
        let mut timeout = now + MAX_WAIT;
        for client in self.reg.values_mut() {
            if now >= client.next_timeout {
                client.handle_input(Input::Timeout(now));
            }
            if client.dirty {
                client.dirty = false;
                client.next_timeout = poll_until_timeout(
                    client,
                    &mut self.queue,
                    socket,
                    &self.shared,
                    &mut self.counters,
                );
            }
            timeout = timeout.min(client.next_timeout);
        }
        timeout
    }

    /// Returns true if anything was propagated.
    fn propagate_queue(&mut self) -> bool {
        if self.queue.is_empty() {
            return false;
        }
        while let Some(p) = self.queue.pop_front() {
            self.propagate(p);
        }
        true
    }

    /// Receives one datagram and hands it to the client whose ICE/DTLS state accepts it.
    /// Returns false when nothing was read.
    fn recv_one(&mut self, socket: &UdpSocket, buf: &mut Vec<u8>, public: SocketAddr) -> bool {
        buf.resize(2000, 0);
        let (n, source) = match socket.recv_from(buf) {
            Ok(v) => v,
            Err(e) => {
                match e.kind() {
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted => {}
                    // Windows reports ICMP port unreachable of an earlier send as
                    // ConnectionReset on the next receive. Not fatal for a shared socket.
                    ErrorKind::ConnectionReset => return true,
                    _ => warn!("UDP receive failed: {}", e.kind()),
                }
                return false;
            }
        };
        self.counters.udp_in += 1;
        let Ok(contents) = buf[..n].try_into() else {
            return true;
        };
        let now = Instant::now();
        let input = Input::Receive(
            now,
            Receive {
                proto: Protocol::Udp,
                source,
                destination: public,
                contents,
            },
        );
        if let Some(client) = self.reg.values_mut().find(|c| c.rtc.accepts(&input)) {
            client.limiter.record(n, now);
            client.handle_input(input);
        } else if buf.first().is_some_and(|b| (20..=63).contains(b)) {
            // DTLS (RFC 7983) that no session accepts yet. The browser is the ICE controlling
            // agent and the DTLS client: it sends its ClientHello as soon as *its* STUN check
            // succeeded, while str0m accepts non-STUN datagrams from an address only once
            // *our* check towards it succeeded, a round trip later. Dropping the ClientHello
            // would stall the handshake until the browser's DTLS retransmission timer (and
            // with a str0m/dimpl peer, through a lost final flight, for up to ~10 s). Keep it
            // briefly and offer it again (`retry_early_dtls`).
            if self.early_dtls.len() >= EARLY_DTLS_MAX {
                self.early_dtls.pop_front();
            }
            self.early_dtls.push_back((now, source, buf[..n].to_vec()));
            trace!("holding early DTLS datagram from {source}");
        } else {
            // Common right after a join (the browser's first STUN request can arrive before
            // the Rtc reached this thread; ICE retransmits) and after a kick.
            trace!("no session accepts datagram from {source}");
        }
        true
    }

    /// Offers held early DTLS datagrams again; drops them after `EARLY_DTLS_TTL`.
    fn retry_early_dtls(&mut self, public: SocketAddr, now: Instant) {
        if self.early_dtls.is_empty() {
            return;
        }
        let mut keep = VecDeque::new();
        while let Some((at, source, data)) = self.early_dtls.pop_front() {
            if now.saturating_duration_since(at) > EARLY_DTLS_TTL {
                continue;
            }
            let Ok(contents) = data.as_slice().try_into() else {
                continue;
            };
            let input = Input::Receive(
                now,
                Receive {
                    proto: Protocol::Udp,
                    source,
                    destination: public,
                    contents,
                },
            );
            if let Some(client) = self.reg.values_mut().find(|c| c.rtc.accepts(&input)) {
                client.limiter.record(data.len(), now);
                client.handle_input(input);
                self.counters.early_dtls += 1;
            } else {
                keep.push_back((at, source, data));
            }
        }
        self.early_dtls = keep;
    }

    /// Once per second: ingress limits, connect and answer timeouts.
    fn tick(&mut self, now: Instant) {
        let closed = self.reg.close_where(|e| {
            let c = &mut e.value;
            c.limiter.tick(now);
            if c.limiter.exceeded(now) {
                return Some(CloseReason::IngressLimit);
            }
            if !c.connected && now.saturating_duration_since(c.joined_at) > CONNECT_TIMEOUT {
                return Some(CloseReason::Failed);
            }
            if c.pending_since
                .is_some_and(|t| now.saturating_duration_since(t) > ANSWER_TIMEOUT)
            {
                return Some(CloseReason::Failed);
            }
            None
        });
        self.report_all(closed);
    }

    fn publish_stats(&self) {
        let c = &self.counters;
        let mut rooms: HashMap<&str, usize> = HashMap::new();
        let mut limited = 0;
        for e in self.reg.iter() {
            *rooms.entry(&e.room).or_default() += 1;
            limited += usize::from(e.value.limiter.limited());
        }
        let v = json!({
            "pid": std::process::id(),
            "sessions": self.reg.len(),
            "control": self.sink.is_some(),
            "rooms": rooms,
            "ingressLimited": limited,
            "framesIn": c.frames_in,
            "bytesIn": c.bytes_in,
            "framesOut": c.frames_out,
            "bytesOut": c.bytes_out,
            "framesDroppedIngress": c.frames_dropped_ingress,
            "earlyDtls": c.early_dtls,
            "udpIn": c.udp_in,
            "udpOut": c.udp_out,
            "keyframeRequests": c.keyframe_requests,
            "layerSwitches": c.layer_switches,
            "loops": c.loops,
        });
        *self.shared.stats.lock().unwrap() = v;
    }

    fn propagate(&mut self, p: Propagated) {
        let counters = &mut self.counters;
        match p {
            Propagated::TrackOpen(origin, room, track_in) => {
                for e in self.reg.iter_mut() {
                    if e.value.id != origin && *e.room == *room {
                        e.value.handle_track_open(track_in.clone());
                    }
                }
            }
            Propagated::MediaData(origin, room, data) => {
                let mut needs: Vec<(Mid, Option<Rid>)> = vec![];
                for e in self.reg.iter_mut() {
                    if e.value.id != origin
                        && *e.room == *room
                        && let Some(n) = e.value.handle_media_data_out(origin, &data, counters)
                    {
                        needs.push(n);
                    }
                }
                needs.dedup();
                if !needs.is_empty()
                    && let Some(p) = self.reg.values_mut().find(|c| c.id == origin)
                {
                    for (mid, rid) in needs {
                        if p.request_keyframe_throttled(mid, rid, KeyframeRequestKind::Pli) {
                            counters.keyframe_requests += 1;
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
                if let Some(p) = self.reg.values_mut().find(|c| c.id == origin)
                    && p.request_keyframe_throttled(mid, rid, kind)
                {
                    counters.keyframe_requests += 1;
                }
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
        if let Some(t) = client.poll_output(queue, socket, shared, counters) {
            return t;
        }
    }
}

/// An incoming (published) m-line of one client.
#[derive(Debug)]
struct TrackIn {
    origin: ClientId,
    /// Publisher's peer id, for the msid towards subscribers and for layer events.
    peer: Arc<str>,
    mid: Mid,
    kind: MediaKind,
    /// Simulcast layers announced by the publisher, empty without simulcast.
    rids: Vec<Rid>,
}

#[derive(Debug)]
struct TrackInEntry {
    id: Arc<TrackIn>,
    /// The first frame arrived and the track was offered to subscribers. Clients pre-create
    /// idle sendonly m-lines; announcing only live ones keeps subscriber SDPs small.
    announced: bool,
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
    Forward {
        switched: bool,
    },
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
        if switched && let Some((last, at)) = self.last_out {
            let gap = now.saturating_duration_since(at).as_secs_f64() * f64::from(freq.get());
            self.ts_offset = last as i64 + (gap as i64).max(1) - n;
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
    sid: Arc<str>,
    room: Arc<str>,
    peer: Arc<str>,
    rtc: Rtc,
    /// Event channel of the control connection this session belongs to.
    events: Sender<String>,
    joined_at: Instant,
    connected: bool,
    /// Why the Rtc was disconnected from inside the loop (reported when it is reaped).
    close_reason: Option<CloseReason>,
    pending: Option<SdpPendingOffer>,
    pending_since: Option<Instant>,
    tracks_in: Vec<TrackInEntry>,
    tracks_out: Vec<TrackOut>,
    /// Requested simulcast layer per publisher peer.
    layer_pref: HashMap<String, Rid>,
    limiter: IngressLimiter,
    /// Deadline str0m reported at the last poll.
    next_timeout: Instant,
    /// Input was handled or media written since the last poll: poll before sleeping.
    dirty: bool,
}

/// Events propagated between clients.
enum Propagated {
    TrackOpen(ClientId, Arc<str>, Weak<TrackIn>),
    /// Boxed: `MediaData` is large and moves through the queue once per frame.
    MediaData(ClientId, Arc<str>, Box<MediaData>),
    KeyframeRequest {
        origin: ClientId,
        mid: Mid,
        rid: Option<Rid>,
        kind: KeyframeRequestKind,
    },
}

impl Client {
    #[allow(clippy::too_many_arguments)]
    fn new(
        id: ClientId,
        sid: &str,
        room: &str,
        peer: &str,
        rtc: Rtc,
        events: Sender<String>,
        limiter: IngressLimiter,
        now: Instant,
    ) -> Client {
        Client {
            id,
            sid: sid.into(),
            room: room.into(),
            peer: peer.into(),
            rtc,
            events,
            joined_at: now,
            connected: false,
            close_reason: None,
            pending: None,
            pending_since: None,
            tracks_in: vec![],
            tracks_out: vec![],
            layer_pref: HashMap::new(),
            limiter,
            next_timeout: now,
            dirty: true,
        }
    }

    fn fail(&mut self, reason: CloseReason) {
        self.close_reason.get_or_insert(reason);
        self.rtc.disconnect();
    }

    fn handle_input(&mut self, input: Input) {
        if !self.rtc.is_alive() {
            return;
        }
        self.dirty = true;
        if let Err(e) = self.rtc.handle_input(input) {
            debug!("session {} input failed: {e:?}", self.sid);
            self.fail(CloseReason::Failed);
        }
    }

    fn send(&self, v: Value) {
        let _ = self.events.send(v.to_string());
    }

    /// Returns the next deadline once str0m has nothing more to do right now.
    fn poll_output(
        &mut self,
        queue: &mut VecDeque<Propagated>,
        socket: &UdpSocket,
        shared: &Shared,
        counters: &mut Counters,
    ) -> Option<Instant> {
        if !self.rtc.is_alive() {
            return Some(Instant::now());
        }
        if self.negotiate_if_needed() {
            return None;
        }
        match self.rtc.poll_output() {
            Ok(Output::Transmit(t)) => {
                counters.udp_out += 1;
                if let Err(e) = socket.send_to(&t.contents, t.destination) {
                    debug!("UDP send to {} failed: {e}", t.destination);
                }
                None
            }
            Ok(Output::Timeout(t)) => Some(t),
            Ok(Output::Event(e)) => {
                self.handle_event(e, queue, shared, counters);
                None
            }
            Err(e) => {
                debug!("session {} poll_output failed: {e:?}", self.sid);
                self.fail(CloseReason::Failed);
                Some(Instant::now())
            }
        }
    }

    fn handle_event(
        &mut self,
        e: Event,
        queue: &mut VecDeque<Propagated>,
        shared: &Shared,
        counters: &mut Counters,
    ) {
        match e {
            Event::Connected => {
                self.connected = true;
                debug!("session {} connected", self.sid);
                self.send(json!({ "type": "connected", "session": &*self.sid }));
            }
            Event::IceConnectionStateChange(s) => {
                if s == IceConnectionState::Disconnected {
                    // No ICE restart: the browser rejoins through Node.
                    self.fail(CloseReason::Failed);
                }
            }
            Event::MediaAdded(m) => {
                if m.direction != Direction::RecvOnly {
                    // Our own SendOnly m-lines towards this subscriber.
                    return;
                }
                let rids = m
                    .simulcast
                    .map(|s| {
                        let layers = if s.send.is_empty() { s.recv } else { s.send };
                        layers.into_iter().map(|l| l.rid).collect()
                    })
                    .unwrap_or_default();
                debug!(
                    "session {} publishes {:?} mid={} rids={:?}",
                    self.sid, m.kind, m.mid, rids
                );
                self.tracks_in.push(TrackInEntry {
                    id: Arc::new(TrackIn {
                        origin: self.id,
                        peer: self.peer.clone(),
                        mid: m.mid,
                        kind: m.kind,
                        rids,
                    }),
                    announced: false,
                    last_keyframe_request: HashMap::new(),
                });
            }
            Event::MediaData(data) => {
                let Some(entry) = self.tracks_in.iter_mut().find(|t| t.id.mid == data.mid) else {
                    return;
                };
                let kind = entry.id.kind;
                counters.frames_in += 1;
                counters.bytes_in += data.data.len() as u64;
                if kind == MediaKind::Video && self.limiter.limited() {
                    counters.frames_dropped_ingress += 1;
                    return;
                }
                if let Some(inspector) = &shared.inspector {
                    inspector.lock().unwrap().observe(&self.peer, kind, &data);
                }
                if !entry.announced {
                    entry.announced = true;
                    queue.push_back(Propagated::TrackOpen(
                        self.id,
                        self.room.clone(),
                        Arc::downgrade(&entry.id),
                    ));
                }
                if !data.contiguous && kind == MediaKind::Video {
                    self.request_keyframe_throttled(data.mid, data.rid, KeyframeRequestKind::Fir);
                }
                queue.push_back(Propagated::MediaData(
                    self.id,
                    self.room.clone(),
                    Box::new(data),
                ));
            }
            Event::KeyframeRequest(req) => {
                if let Some(p) = self.handle_incoming_keyframe_req(req) {
                    queue.push_back(p);
                }
            }
            _ => {}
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

    fn handle_incoming_keyframe_req(&self, req: KeyframeRequest) -> Option<Propagated> {
        let track_out = self.tracks_out.iter().find(|t| t.mid() == Some(req.mid))?;
        let track_in = track_out.track_in.upgrade()?;
        let rid = if track_in.rids.is_empty() {
            None
        } else {
            track_out.sel.current.or(track_out.sel.wanted)
        };
        Some(Propagated::KeyframeRequest {
            origin: track_in.origin,
            mid: track_in.mid,
            rid,
            kind: req.kind,
        })
    }

    fn default_layer(&self, track_in: &TrackIn) -> Option<Rid> {
        if track_in.rids.is_empty() {
            return None;
        }
        if let Some(pref) = self.layer_pref.get(&*track_in.peer)
            && track_in.rids.contains(pref)
        {
            return Some(*pref);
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
    fn select_layer(&mut self, publisher: &str, rid: Rid) -> Vec<(Mid, Option<Rid>)> {
        self.layer_pref.insert(publisher.to_string(), rid);
        let mut requests = vec![];
        for t in &mut self.tracks_out {
            let Some(ti) = t.track_in.upgrade() else {
                continue;
            };
            if *ti.peer == *publisher && ti.kind == MediaKind::Video && ti.rids.contains(&rid) {
                t.sel.wanted = Some(rid);
                if t.sel.current != Some(rid) {
                    requests.push((ti.mid, Some(rid)));
                }
            }
        }
        debug!("session {} selects layer {rid} of {publisher}", self.sid);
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
        let mut publisher: Option<Arc<str>> = None;
        let t = self.tracks_out.iter_mut().find(|o| {
            if !matches!(o.state, TrackOutState::Open(_)) {
                return false;
            }
            match o.track_in.upgrade() {
                Some(i) if i.origin == origin && i.mid == data.mid => {
                    publisher = Some(i.peer.clone());
                    true
                }
                _ => false,
            }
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
                        let _ = self.events.send(
                            json!({
                                "type": "layer",
                                "session": &*self.sid,
                                "publisher": publisher.as_deref(),
                                "rid": rid.to_string(),
                            })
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
            debug!("session {} write failed: {e:?}", self.sid);
            self.fail(CloseReason::Failed);
            return None;
        }
        counters.frames_out += 1;
        counters.bytes_out += data.data.len() as u64;
        need
    }

    /// Server-initiated renegotiation adding/removing outgoing m-lines (offer sent to Node).
    /// Returns true if an offer was sent.
    fn negotiate_if_needed(&mut self) -> bool {
        if !self.connected || self.pending.is_some() {
            return false;
        }
        for track in &mut self.tracks_out {
            if let TrackOutState::Open(m) = track.state
                && track.track_in.upgrade().is_none()
            {
                track.state = TrackOutState::ToStop(m);
            }
        }
        self.tracks_out
            .retain(|t| !(t.state == TrackOutState::ToOpen && t.track_in.strong_count() == 0));

        let mut change = self.rtc.sdp_api();
        for track in &mut self.tracks_out {
            match track.state {
                TrackOutState::ToOpen => {
                    if let Some(ti) = track.track_in.upgrade() {
                        // msid stream id and track id `<publisherPeer>.<publisherMid>`: the
                        // browser maps the track to a participant and to the stream the
                        // publisher announced end-to-end encrypted. UUID (36) + '.' + mid
                        // (<= 16) stays below the 64 character msid limit.
                        let id = format!("{}.{}", ti.peer, ti.mid);
                        let mid = change.add_media(
                            ti.kind,
                            Direction::SendOnly,
                            Some(id.clone()),
                            Some(id),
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
        self.send(json!({ "type": "offer", "session": &*self.sid, "sdp": offer.to_sdp_string() }));
        self.pending = Some(pending);
        self.pending_since = Some(Instant::now());
        true
    }

    /// Err: the answer did not fit the pending offer (the session is closed `rejected`).
    fn handle_answer(&mut self, answer: SdpAnswer) -> Result<(), ()> {
        self.dirty = true;
        let Some(pending) = self.pending.take() else {
            debug!(
                "session {} sent an answer without a pending offer",
                self.sid
            );
            return Ok(());
        };
        self.pending_since = None;
        if let Err(e) = self.rtc.sdp_api().accept_answer(pending, answer) {
            debug!("session {} answer rejected: {e:?}", self.sid);
            return Err(());
        }
        for track in &mut self.tracks_out {
            if let TrackOutState::Negotiating(m) = track.state {
                track.state = TrackOutState::Open(m);
            }
        }
        self.tracks_out
            .retain(|t| !matches!(t.state, TrackOutState::NegotiatingStop(_)));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    const R1: &str = "00000000-0000-0000-0000-0000000000a1";
    const R2: &str = "00000000-0000-0000-0000-0000000000a2";
    const A: &str = "aaaaaaaa-0000-0000-0000-000000000000";
    const B: &str = "bbbbbbbb-0000-0000-0000-000000000000";

    fn provider() {
        str0m::crypto::from_feature_flags().install_process_default();
    }

    fn new_sfu(max_sessions: usize, max_room_size: usize) -> Sfu {
        provider();
        let shared = Arc::new(Shared {
            inspector: None,
            stats: Mutex::new(json!({})),
        });
        Sfu::new(
            Limits {
                max_sessions,
                max_room_size,
                max_ingress_kbps: 5000,
            },
            shared,
        )
    }

    /// An offer as a browser client would make it (str0m playing the browser).
    fn client_offer(video: bool, data_channel: bool) -> String {
        provider();
        let mut rtc = Rtc::builder()
            .clear_codecs()
            .enable_opus(true, false)
            .enable_vp8(true)
            .build(Instant::now());
        let mut api = rtc.sdp_api();
        api.add_media(MediaKind::Audio, Direction::SendOnly, None, None, None);
        if video {
            api.add_media(MediaKind::Video, Direction::SendOnly, None, None, None);
        }
        if data_channel {
            api.add_channel("x".into());
        }
        let (offer, _) = api.apply().unwrap();
        offer.to_sdp_string()
    }

    fn public() -> SocketAddr {
        "127.0.0.1:4421".parse().unwrap()
    }

    fn join(sfu: &mut Sfu, conn: u64, sid: &str, room: &str, peer: &str) {
        let (rtc, answer) =
            prepare_join(&client_offer(true, false), public(), Instant::now()).unwrap();
        sfu.handle_command(
            Command::Node {
                conn,
                cmd: NodeCommand::Join {
                    session: sid.into(),
                    room: room.into(),
                    peer: peer.into(),
                    max_room_size: None,
                    rtc: Box::new(rtc),
                    answer,
                },
            },
            Instant::now(),
        );
    }

    fn node(sfu: &mut Sfu, conn: u64, cmd: NodeCommand) {
        sfu.handle_command(Command::Node { conn, cmd }, Instant::now());
    }

    fn attach(sfu: &mut Sfu, conn: u64) -> mpsc::Receiver<String> {
        let (tx, rx) = mpsc::channel();
        sfu.handle_command(Command::Attach { conn, events: tx }, Instant::now());
        rx
    }

    /// (type, session, reason) of the queued events.
    fn events(rx: &mpsc::Receiver<String>) -> Vec<(String, String, String)> {
        rx.try_iter()
            .map(|s| {
                let v: Value = serde_json::from_str(&s).unwrap();
                let f = |k: &str| v[k].as_str().unwrap_or_default().to_string();
                (f("type"), f("session"), f("reason"))
            })
            .collect()
    }

    fn ev(t: &str, s: &str, r: &str) -> (String, String, String) {
        (t.into(), s.into(), r.into())
    }

    #[test]
    fn prepare_join_answers_audio_video_and_rejects_data_channels() {
        let (_, answer) =
            prepare_join(&client_offer(true, false), public(), Instant::now()).unwrap();
        assert_eq!(answer.matches("\nm=").count(), 2);
        assert!(answer.contains("a=recvonly"));
        assert!(answer.contains("127.0.0.1 4421 typ host"));
        assert_eq!(
            prepare_join(&client_offer(false, true), public(), Instant::now()).err(),
            Some("only audio and video m-lines are allowed")
        );
        assert_eq!(
            prepare_join("v=0", public(), Instant::now()).err(),
            Some("no m-lines")
        );
        let sendrecv = client_offer(true, false).replace("a=sendonly", "a=sendrecv");
        assert_eq!(
            prepare_join(&sendrecv, public(), Instant::now()).err(),
            Some("m-line is not sendonly")
        );
    }

    #[test]
    fn join_answer_replace_kick_and_close_room() {
        let mut sfu = new_sfu(10, 10);
        let rx = attach(&mut sfu, 1);
        join(&mut sfu, 1, "a1", R1, A);
        join(&mut sfu, 1, "b1", R1, B);
        join(&mut sfu, 1, "a2", R2, A);
        assert_eq!(
            events(&rx),
            [
                ev("answer", "a1", ""),
                ev("answer", "b1", ""),
                ev("answer", "a2", "")
            ]
        );
        // Rejoin of A in R1 replaces only that session.
        join(&mut sfu, 1, "a1-new", R1, A);
        assert_eq!(
            events(&rx),
            [ev("closed", "a1", "replaced"), ev("answer", "a1-new", "")]
        );
        // Kick A from R1: A stays in R2.
        node(
            &mut sfu,
            1,
            NodeCommand::Kick {
                room: R1.into(),
                peer: A.into(),
            },
        );
        assert_eq!(events(&rx), [ev("closed", "a1-new", "kicked")]);
        assert!(sfu.reg.get("a2").is_some() && sfu.reg.get("b1").is_some());
        node(&mut sfu, 1, NodeCommand::CloseRoom { room: R1.into() });
        assert_eq!(events(&rx), [ev("closed", "b1", "room-closed")]);
        node(
            &mut sfu,
            1,
            NodeCommand::Leave {
                session: "a2".into(),
            },
        );
        assert_eq!(events(&rx), [ev("closed", "a2", "left")]);
        node(
            &mut sfu,
            1,
            NodeCommand::Leave {
                session: "a2".into(),
            },
        );
        assert!(events(&rx).is_empty());
        assert_eq!(sfu.reg.len(), 0);
    }

    #[test]
    fn limits_and_rejects_are_reported() {
        let mut sfu = new_sfu(2, 1);
        let rx = attach(&mut sfu, 1);
        join(&mut sfu, 1, "a", R1, A);
        join(&mut sfu, 1, "b", R1, B);
        join(&mut sfu, 1, "c", R2, B);
        join(&mut sfu, 1, "d", "00000000-0000-0000-0000-0000000000a3", B);
        assert_eq!(
            events(&rx),
            [
                ev("answer", "a", ""),
                ev("closed", "b", "room-full"),
                ev("answer", "c", ""),
                ev("closed", "d", "server-full")
            ]
        );
        node(
            &mut sfu,
            1,
            NodeCommand::Reject {
                session: "zz".into(),
            },
        );
        node(
            &mut sfu,
            1,
            NodeCommand::Reject {
                session: "c".into(),
            },
        );
        assert_eq!(
            events(&rx),
            [
                ev("closed", "zz", "rejected"),
                ev("closed", "c", "rejected")
            ]
        );
        // A bad answer to a session without a pending offer is ignored.
        let answer = SdpAnswer::from_sdp_string(&client_offer(false, false)).unwrap();
        node(
            &mut sfu,
            1,
            NodeCommand::Answer {
                session: "a".into(),
                answer,
            },
        );
        assert!(events(&rx).is_empty());
        assert!(sfu.reg.get("a").is_some());
    }

    #[test]
    fn control_connection_replacement_and_loss_close_everything() {
        let mut sfu = new_sfu(10, 10);
        let rx1 = attach(&mut sfu, 1);
        join(&mut sfu, 1, "a", R1, A);
        join(&mut sfu, 1, "b", R2, B);
        events(&rx1);

        let rx2 = attach(&mut sfu, 2);
        assert_eq!(
            events(&rx1),
            [
                ev("closed", "a", "control-closed"),
                ev("closed", "b", "control-closed")
            ]
        );
        // The old connection's channel is gone, so its writer ends.
        assert!(matches!(
            rx1.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
        // Late commands of the old connection are ignored.
        join(&mut sfu, 1, "late", R1, A);
        assert_eq!(sfu.reg.len(), 0);
        assert!(events(&rx2).is_empty());
        // The old connection's thread ending does not affect the new one.
        join(&mut sfu, 2, "c", R1, A);
        sfu.handle_command(Command::Detach { conn: 1 }, Instant::now());
        assert_eq!(sfu.reg.len(), 1);
        // Losing the active connection closes all its sessions.
        sfu.handle_command(Command::Detach { conn: 2 }, Instant::now());
        assert_eq!(sfu.reg.len(), 0);
        assert_eq!(
            events(&rx2),
            [ev("answer", "c", ""), ev("closed", "c", "control-closed")]
        );
        join(&mut sfu, 2, "d", R1, A);
        assert_eq!(sfu.reg.len(), 0);
    }

    #[test]
    fn early_dtls_is_held_briefly_and_bounded() {
        let mut sfu = new_sfu(10, 10);
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let public = sock.local_addr().unwrap();
        let sender = UdpSocket::bind("127.0.0.1:0").unwrap();
        let mut buf = vec![0u8; 2000];
        // A DTLS handshake record (content type 22) and a non-DTLS datagram nobody accepts.
        let mut dtls = vec![22u8, 0xfe, 0xfd];
        dtls.resize(100, 0);
        sender.send_to(&dtls, public).unwrap();
        assert!(sfu.recv_one(&sock, &mut buf, public));
        sender.send_to(&[0x80; 40], public).unwrap();
        assert!(sfu.recv_one(&sock, &mut buf, public));
        assert_eq!(sfu.early_dtls.len(), 1);
        assert_eq!(sfu.early_dtls[0].1, sender.local_addr().unwrap());
        // Still no session accepts it: kept until the TTL, then dropped.
        let now = Instant::now();
        sfu.retry_early_dtls(public, now);
        assert_eq!(sfu.early_dtls.len(), 1);
        sfu.retry_early_dtls(public, now + EARLY_DTLS_TTL + Duration::from_millis(10));
        assert!(sfu.early_dtls.is_empty());
        // Bounded: the oldest are dropped.
        for _ in 0..EARLY_DTLS_MAX + 5 {
            sender.send_to(&dtls, public).unwrap();
            assert!(sfu.recv_one(&sock, &mut buf, public));
        }
        assert_eq!(sfu.early_dtls.len(), EARLY_DTLS_MAX);
    }

    #[test]
    fn unconnected_session_times_out() {
        let mut sfu = new_sfu(10, 10);
        let rx = attach(&mut sfu, 1);
        join(&mut sfu, 1, "a", R1, A);
        events(&rx);
        sfu.tick(Instant::now() + Duration::from_secs(5));
        assert!(events(&rx).is_empty());
        sfu.tick(Instant::now() + CONNECT_TIMEOUT + Duration::from_secs(1));
        assert_eq!(events(&rx), [ev("closed", "a", "failed")]);
    }

    /// A str0m instance playing a browser: one sendonly audio m-line, own UDP socket.
    struct Peer {
        rtc: Rtc,
        sock: UdpSocket,
        pending: Option<SdpPendingOffer>,
        mid: Mid,
        connected: bool,
        received: usize,
        /// Highest sequence number (first 4 payload bytes) received.
        max_seq: Option<u32>,
        ts: u64,
    }

    impl Peer {
        fn new() -> (Peer, String) {
            provider();
            let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
            let mut rtc = Rtc::builder()
                .clear_codecs()
                .enable_opus(true, false)
                .enable_vp8(true)
                .build(Instant::now());
            rtc.add_local_candidate(Candidate::host(sock.local_addr().unwrap(), "udp").unwrap());
            let mut api = rtc.sdp_api();
            let mid = api.add_media(MediaKind::Audio, Direction::SendOnly, None, None, None);
            let (offer, pending) = api.apply().unwrap();
            let peer = Peer {
                rtc,
                sock,
                pending: Some(pending),
                mid,
                connected: false,
                received: 0,
                max_seq: None,
                ts: 0,
            };
            (peer, offer.to_sdp_string())
        }

        fn accept_answer(&mut self, sdp: &str) {
            let answer = SdpAnswer::from_sdp_string(sdp).unwrap();
            let pending = self.pending.take().unwrap();
            self.rtc.sdp_api().accept_answer(pending, answer).unwrap();
        }

        fn accept_offer(&mut self, sdp: &str) -> String {
            let offer = SdpOffer::from_sdp_string(sdp).unwrap();
            self.rtc
                .sdp_api()
                .accept_offer(offer)
                .unwrap()
                .to_sdp_string()
        }

        fn send_audio(&mut self) {
            if !self.connected {
                return;
            }
            let time = MediaTime::new(self.ts, str0m::media::Frequency::FORTY_EIGHT_KHZ);
            // The SFU forwards payloads opaquely: tag each frame with its sequence number.
            let mut frame = vec![0xa5; 60];
            frame[..4].copy_from_slice(&self.sent().to_be_bytes());
            self.ts += 960;
            let w = self.rtc.writer(self.mid).unwrap();
            let pt = w.payload_params().next().unwrap().pt();
            w.write(pt, Instant::now(), time, frame).unwrap();
        }

        /// Frames sent so far (= sequence number of the next frame).
        fn sent(&self) -> u32 {
            (self.ts / 960) as u32
        }

        fn drive(&mut self, max: Duration) {
            let deadline = Instant::now() + max;
            let local = self.sock.local_addr().unwrap();
            let mut buf = vec![0u8; 2000];
            loop {
                let timeout = loop {
                    match self.rtc.poll_output().unwrap() {
                        Output::Timeout(t) => break t,
                        Output::Transmit(t) => {
                            let _ = self.sock.send_to(&t.contents, t.destination);
                        }
                        Output::Event(Event::Connected) => self.connected = true,
                        Output::Event(Event::MediaData(d)) => {
                            self.received += 1;
                            let seq = u32::from_be_bytes(d.data[..4].try_into().unwrap());
                            self.max_seq = Some(self.max_seq.map_or(seq, |m| m.max(seq)));
                        }
                        Output::Event(_) => {}
                    }
                };
                let now = Instant::now();
                if now >= deadline {
                    return;
                }
                let wait = timeout
                    .min(deadline)
                    .saturating_duration_since(now)
                    .max(Duration::from_millis(1));
                self.sock.set_read_timeout(Some(wait)).unwrap();
                if let Ok((n, source)) = self.sock.recv_from(&mut buf) {
                    let input = Input::Receive(
                        Instant::now(),
                        Receive {
                            proto: Protocol::Udp,
                            source,
                            destination: local,
                            contents: buf[..n].try_into().unwrap(),
                        },
                    );
                    self.rtc.handle_input(input).unwrap();
                }
                self.rtc
                    .handle_input(Input::Timeout(Instant::now()))
                    .unwrap();
            }
        }
    }

    /// Two str0m "browsers" in one room through the real media loop over loopback UDP:
    /// lazy announcement, msid naming, forwarding, and a kick that stops forwarding at once.
    #[test]
    fn end_to_end_forwarding_lazy_announcement_and_kick() {
        provider();
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let public = sock.local_addr().unwrap();
        let shared = Arc::new(Shared {
            inspector: Some(Mutex::new(Inspector::default())),
            stats: Mutex::new(json!({})),
        });
        let limits = Limits {
            max_sessions: 10,
            max_room_size: 10,
            max_ingress_kbps: 5000,
        };
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let loop_shared = shared.clone();
        let media = std::thread::spawn(move || run(sock, public, cmd_rx, loop_shared, limits));
        let (ev_tx, ev_rx) = mpsc::channel();
        cmd_tx
            .send(Command::Attach {
                conn: 1,
                events: ev_tx,
            })
            .unwrap();

        let (mut a, offer_a) = Peer::new();
        let (mut b, offer_b) = Peer::new();
        for (sid, peer, offer) in [("sa", A, &offer_a), ("sb", B, &offer_b)] {
            let (rtc, answer) = prepare_join(offer, public, Instant::now()).unwrap();
            let cmd = NodeCommand::Join {
                session: sid.into(),
                room: R1.into(),
                peer: peer.into(),
                max_room_size: None,
                rtc: Box::new(rtc),
                answer,
            };
            cmd_tx.send(Command::Node { conn: 1, cmd }).unwrap();
        }

        let mut seen: Vec<Value> = vec![];
        let mut answered = 0;
        // Pumps both peers and handles SFU events like Node + browsers would.
        let mut pump = |a: &mut Peer, b: &mut Peer, seen: &mut Vec<Value>, send: bool| {
            if send {
                a.send_audio();
            }
            a.drive(Duration::from_millis(10));
            b.drive(Duration::from_millis(10));
            while let Ok(text) = ev_rx.try_recv() {
                let v: Value = serde_json::from_str(&text).unwrap();
                let sdp = v["sdp"].as_str().unwrap_or_default().to_string();
                let target = if v["session"] == "sa" {
                    &mut *a
                } else {
                    &mut *b
                };
                match v["type"].as_str().unwrap() {
                    "answer" => target.accept_answer(&sdp),
                    "offer" => {
                        let answer = target.accept_offer(&sdp);
                        let session = v["session"].as_str().unwrap().to_string();
                        let answer = SdpAnswer::from_sdp_string(&answer).unwrap();
                        let cmd = NodeCommand::Answer { session, answer };
                        cmd_tx.send(Command::Node { conn: 1, cmd }).unwrap();
                        answered += 1;
                    }
                    _ => {}
                }
                seen.push(v);
            }
        };
        let types = |seen: &[Value], t: &str, s: &str| {
            seen.iter()
                .filter(|v| v["type"] == t && v["session"] == s)
                .count()
        };

        let start = Instant::now();
        while types(&seen, "connected", "sa") + types(&seen, "connected", "sb") < 2 {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "not connected: {seen:?}"
            );
            pump(&mut a, &mut b, &mut seen, false);
        }
        // Nobody sent media yet: no track is announced.
        for _ in 0..20 {
            pump(&mut a, &mut b, &mut seen, false);
        }
        assert_eq!(types(&seen, "offer", "sa") + types(&seen, "offer", "sb"), 0);

        // A starts sending: B gets an offer naming A's track `<peer>.<mid>`, then frames.
        let start = Instant::now();
        while b.received < 20 {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "no media: a.connected={} b.connected={} a.sent={} b.received={} stats={} seen={seen:?}",
                a.connected,
                b.connected,
                a.sent(),
                b.received,
                shared.stats.lock().unwrap()
            );
            pump(&mut a, &mut b, &mut seen, true);
        }
        let offer = seen
            .iter()
            .find(|v| v["type"] == "offer" && v["session"] == "sb")
            .unwrap();
        let msid = format!("a=msid:{A}.{m} {A}.{m}", m = a.mid);
        assert!(offer["sdp"].as_str().unwrap().contains(&msid), "{offer}");
        // B publishes an idle m-line: A never gets an offer.
        assert_eq!(types(&seen, "offer", "sa"), 0);

        // Kick A: closed at once, and B gets no further frame of A.
        cmd_tx
            .send(Command::Node {
                conn: 1,
                cmd: NodeCommand::Kick {
                    room: R1.into(),
                    peer: A.into(),
                },
            })
            .unwrap();
        let start = Instant::now();
        while types(&seen, "closed", "sa") == 0 {
            assert!(start.elapsed() < Duration::from_secs(5));
            pump(&mut a, &mut b, &mut seen, true);
        }
        // Every frame A sends from now on was sent after the SFU processed the kick.
        let first_after_kick = a.sent();
        let closed = seen.iter().find(|v| v["type"] == "closed").unwrap();
        assert_eq!(closed["reason"], "kicked");
        // Frames forwarded before the kick may still be in flight (debug builds under
        // parallel test load drain slowly); none sent after it may ever arrive.
        for _ in 0..40 {
            pump(&mut a, &mut b, &mut seen, true);
        }
        assert!(a.sent() > first_after_kick + 30);
        // B's m-line for A is removed by renegotiation (timing depends on the machine).
        let start = Instant::now();
        while types(&seen, "offer", "sb") < 2 {
            assert!(start.elapsed() < Duration::from_secs(10), "{seen:?}");
            pump(&mut a, &mut b, &mut seen, false);
        }
        let max_seq = b.max_seq.unwrap();
        assert!(
            max_seq < first_after_kick,
            "frame {max_seq} sent after the kick (from {first_after_kick}) was forwarded"
        );
        assert_eq!(types(&seen, "offer", "sb"), 2, "{seen:?}");
        assert_eq!(answered, 2);

        let report = shared.inspector.as_ref().unwrap().lock().unwrap().report();
        assert_eq!(report["publishers"][0]["publisher"], A);
        assert_eq!(report["tracks"][0]["kind"], "audio");

        drop(cmd_tx);
        media.join().unwrap();
    }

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
        assert!(matches!(
            sel.decide(l, true),
            LayerDecision::Forward { switched: false }
        ));

        let t0 = Instant::now();
        let f = str0m::media::Frequency::NINETY_KHZ;
        let out1 = sel.map_time(MediaTime::new(1_000_000, f), t0, false);
        assert_eq!(out1.numer(), 1_000_000);

        // Request the high layer: keep forwarding low until a high keyframe arrives.
        sel.wanted = Some(h);
        assert!(matches!(sel.decide(l, false), LayerDecision::ForwardAndRequest(r) if r == h));
        assert!(matches!(sel.decide(h, false), LayerDecision::DropAndRequest(r) if r == h));
        assert!(matches!(
            sel.decide(h, true),
            LayerDecision::Forward { switched: true }
        ));
        assert!(matches!(sel.decide(l, false), LayerDecision::Drop));

        // The high layer has an unrelated time base; output continues after out1.
        let t1 = t0 + Duration::from_millis(33);
        let out2 = sel.map_time(MediaTime::new(5, f), t1, true);
        assert!(out2.numer() > out1.numer());
        assert!(out2.numer() - out1.numer() < 90_000 / 10);
        let out3 = sel.map_time(
            MediaTime::new(5 + 3000, f),
            t1 + Duration::from_millis(33),
            false,
        );
        assert_eq!(out3.numer() - out2.numer(), 3000);
    }
}

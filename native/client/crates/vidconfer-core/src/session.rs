//! One call: port of apps/web/src/conference.ts (guest parts here, host parts in `host.rs`: (relay socket, admission,
//! relay socket, admission, waiting room, certificate, renewal, reconnection, room state,
//! host commands, chat, mute requests) and of apps/web/src/media/mesh.ts (signed hello, ordered signalling with
//! sequence numbers, deterministic initial offerer, perfect negotiation, ICE restarts, the
//! `vidconfer-control` data channel, connection routes).
//!
//! One task owns all state. WebRTC callbacks only forward events into a channel, so every
//! signal is verified and applied strictly in arrival order, like the promise queues of
//! mesh.ts. The browser client is the reference; deviations are noted where they occur.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use libwebrtc::audio_stream::native::NativeAudioStream;
use libwebrtc::prelude::*;
use libwebrtc::stats::{IceCandidateType, RtcStats};
use libwebrtc::video_stream::native::NativeVideoStream;
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use vidconfer_protocol::chat::{self, ChatPayload, RateLimit};
use vidconfer_protocol::{
    self as proto, Admission, IceCandidateInit, IceServer as ProtoIceServer, MuteScope, PeerIdentity, Role,
    RoomState, SessionDescriptionInit, Signal, StreamInfo, StreamKind,
};

use crate::Shared;
use crate::link::Link;
use crate::media::LocalMedia;
use crate::quality::{self, AUDIO_BITRATE, Room};
use crate::video::{VideoSlot, YuvFrame};
use crate::view::{AudioLevel, ChatEntry, PeerStatus, PeerView, Route, ScreenView};
use crate::whiteboard::{self, Whiteboard};

mod host;
pub use host::{DENIED_RENEWED_TEXT, HostCommand, HostStart, LOCKED_TEXT, RECOVERY_ERROR, resolve_host_state};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
const CONTROL_LABEL: &str = "vidconfer-control";

pub const WAITING_TEXT: &str = "Du bist im Warteraum. Der Gastgeber lässt dich gleich herein.";
pub const DENIED_TEXT: &str = "Der Gastgeber hat deine Teilnahme abgelehnt.";
pub const MUTED_TEXT: &str = "Der Gastgeber hat dein Mikrofon stummgeschaltet.";
pub const LEFT_TEXT: &str = "Du hast die Konferenz verlassen.";
const REMOVED_TEXT: &str = "Der Gastgeber hat deine Teilnahme beendet.";
pub const INVITE_RENEWED_TEXT: &str =
    "Der Gastgeber hat den Einladungslink erneuert. Dieser Link gilt nicht mehr; bitte um den aktuellen Link.";
pub const OUTDATED_TEXT: &str =
    "Diese Version von VidConfer für Windows passt nicht mehr zum Server. Bitte die App aktualisieren.";
const UNREACHABLE_TEXT: &str =
    "Gerade ist niemand direkt verbunden. Die Nachricht wurde nicht gesendet; dein Entwurf bleibt erhalten.";
/// Signed mute requests for everyone, signed this long before joining, are not for us.
const CLOCK_MARGIN_MS: i64 = 5000;

/// Commands from the interface.
#[derive(Debug, Clone)]
pub enum Command {
    SendChat { request: u64, text: String },
    LocalMute(String),
    RetryConnections,
    DismissMuteNotice,
    Leave,
    /// Whiteboard: starts a stroke at board coordinates (0 to 10 000 on both axes) with
    /// indices into the fixed colour and width lists.
    WhiteboardBegin { color: u8, width: u8, x: f64, y: f64 },
    /// Continues the stroke in progress through these board coordinates.
    WhiteboardExtend(Vec<(f64, f64)>),
    WhiteboardEnd,
    /// Removes this device's newest own stroke ("Rückgängig").
    WhiteboardUndo,
    /// Removes this device's own stroke at this board point (eraser).
    WhiteboardErase { x: f64, y: f64 },
    /// "Alles löschen" (host only).
    WhiteboardClear,
    /// Diagnostics for interop checks only: sends a whiteboard message as is, bypassing the
    /// local rules, to show that receivers enforce them.
    WhiteboardSendUnchecked(Value),
    /// Host actions (only in a session joined with a host link).
    Host(HostCommand),
}

/// How the call ended.
#[derive(Debug, Clone)]
pub struct Outcome {
    /// Text for the "left" page.
    pub reason: String,
    /// The relay refused access before the call started: back to the preview with this error.
    pub rejected: Option<String>,
}

pub struct SessionConfig {
    pub link: Link,
    pub identity: PeerIdentity,
    pub password: String,
    /// Room expiry from the room check (ms).
    pub expires_at: i64,
    /// Set when joining with a host link: the room state to start from.
    pub host_start: Option<HostStart>,
}

struct RemoteMedia {
    video: Option<Arc<VideoSlot>>,
    audio: Option<RtcAudioTrack>,
}

struct Peer {
    admission: Admission,
    certificate: String,
    pc: Option<PeerConnection>,
    channel: Option<DataChannel>,
    generation: u64,
    authenticated: bool,
    out_sequence: i64,
    in_sequence: i64,
    infos: Vec<StreamInfo>,
    candidates: Vec<IceCandidateInit>,
    making_offer: bool,
    ignore_offer: bool,
    setting_answer: bool,
    remote_sdp: Option<String>,
    status: PeerStatus,
    restart_attempts: u32,
    /// Local track id → sender.
    senders: HashMap<String, RtpSender>,
    channel_open: bool,
    route: Option<Route>,
    /// Remote MediaStream id → media.
    remote: HashMap<String, RemoteMedia>,
    level: Arc<AudioLevel>,
}

enum Event {
    Ice { peer: String, generation: u64, candidate: IceCandidateInit },
    Negotiation { peer: String, generation: u64 },
    State { peer: String, generation: u64, state: PeerConnectionState },
    Channel { peer: String, generation: u64, channel: DataChannel },
    ChannelOpen { peer: String, generation: u64 },
    ChannelClosed { peer: String, generation: u64 },
    ChannelMessage { peer: String, generation: u64, text: String },
    Track { peer: String, generation: u64, track: MediaStreamTrack, streams: Vec<String> },
    RestartIce { peer: String, generation: u64 },
    DisconnectTimeout { peer: String, generation: u64 },
}

impl Event {
    fn key(&self) -> (&str, u64) {
        match self {
            Event::Ice { peer, generation, .. }
            | Event::Negotiation { peer, generation }
            | Event::State { peer, generation, .. }
            | Event::Channel { peer, generation, .. }
            | Event::ChannelOpen { peer, generation }
            | Event::ChannelClosed { peer, generation }
            | Event::ChannelMessage { peer, generation, .. }
            | Event::Track { peer, generation, .. }
            | Event::RestartIce { peer, generation }
            | Event::DisconnectTimeout { peer, generation } => (peer, *generation),
        }
    }
}

struct LastAdmin {
    token: String,
    secret: Option<String>,
    at: Instant,
}

struct ChatState {
    entries: Vec<ChatEntry>,
    keys: HashSet<String>,
    deleted: VecDeque<String>,
    receive_limit: RateLimit,
    send_limit: RateLimit,
    deletion_limit: RateLimit,
}

impl ChatState {
    fn new() -> Self {
        ChatState {
            entries: Vec::new(),
            keys: HashSet::new(),
            deleted: VecDeque::new(),
            receive_limit: RateLimit::new(chat::CHAT_RECEIVE_RATE.0, chat::CHAT_RECEIVE_RATE.1),
            send_limit: RateLimit::new(chat::CHAT_SEND_RATE.0, chat::CHAT_SEND_RATE.1),
            deletion_limit: RateLimit::new(30, 10_000),
        }
    }
    fn is_deleted(&self, key: &str) -> bool {
        self.deleted.iter().any(|k| k == key)
    }
}

pub struct Session {
    cfg: SessionConfig,
    factory: PeerConnectionFactory,
    media: Arc<LocalMedia>,
    shared: Arc<Shared>,
    tx: mpsc::UnboundedSender<Event>,
    rx: mpsc::UnboundedReceiver<Event>,
    commands: mpsc::UnboundedReceiver<Command>,
    media_changes: watch::Receiver<u64>,
    runtime: tokio::runtime::Handle,
    sink: Option<SplitSink<Socket, Message>>,
    /// The current relay connection has proven the session key (or needs no proof).
    proven: bool,
    /// The relay closed this not yet admitted connection because the access token changed.
    reauthenticating: bool,
    certificate: Option<String>,
    authenticated: bool,
    joined: bool,
    signal_online: bool,
    host_online: bool,
    in_waiting_room: bool,
    pending_peers: Vec<(String, String)>,
    peers: HashMap<String, Peer>,
    departed: HashSet<String>,
    revoked: HashSet<String>,
    /// `None` until the first real state arrives (`noState` in conference.ts).
    room_state: Option<RoomState>,
    ice_servers: Option<Vec<ProtoIceServer>>,
    next_generation: u64,
    stop: Option<Outcome>,
    reconnect_at: Option<Instant>,
    reconnect_attempts: u32,
    expires_at: i64,
    expiry_at: Option<Instant>,
    last_admin: Option<LastAdmin>,
    can_invite: bool,
    chat: ChatState,
    mutes: HashMap<String, i64>,
    mute_limit: RateLimit,
    mute_toggle: bool,
    joined_at: i64,
    local_muted: HashSet<String>,
    /// The host side, when this session holds the host's key.
    host: Option<host::Host>,
    whiteboard: Whiteboard,
}

/// Connects to every resolved address at once and keeps the first that answers. "localhost"
/// resolves to ::1 first on Windows; a sequential attempt then waits about two seconds for
/// the refused IPv6 connection when the relay listens on 127.0.0.1 only.
async fn connect_tcp(host: &str, port: u16) -> std::io::Result<TcpStream> {
    let addresses: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host, port)).await?.collect();
    let mut attempts = tokio::task::JoinSet::new();
    for address in addresses {
        attempts.spawn(TcpStream::connect(address));
    }
    let mut last = std::io::Error::new(std::io::ErrorKind::NotFound, "no address");
    while let Some(result) = attempts.join_next().await {
        match result {
            Ok(Ok(stream)) => {
                stream.set_nodelay(true)?;
                return Ok(stream);
            }
            Ok(Err(error)) => last = error,
            Err(error) => last = std::io::Error::other(error),
        }
    }
    Err(last)
}

fn ufrag_of(candidate: &str) -> Option<String> {
    let mut words = candidate.split_whitespace();
    words.by_ref().find(|w| *w == "ufrag").and_then(|_| words.next().map(str::to_owned))
}

/// The `media` data channel message, validated like mesh.ts.
fn parse_media(m: &Value) -> Option<Vec<StreamInfo>> {
    let streams = m["streams"].as_array().filter(|s| s.len() <= 6)?;
    let mut infos = Vec::new();
    for s in streams {
        let mut info: StreamInfo = serde_json::from_value(s.clone()).ok()?;
        if proto::js::utf16_len(&info.id) >= 200 {
            return None;
        }
        info.label = proto::clean_name(&info.label, "Freigabe");
        infos.push(info);
    }
    Some(infos)
}

/// mesh.ts `routeOf(report)`: relay if either end of the selected pair is a relay candidate.
fn route_of(stats: &[RtcStats]) -> Option<Route> {
    let by_id = |id: &str| stats.iter().find(|s| stat_id(s) == id);
    let mut pair = None;
    for s in stats {
        if let RtcStats::Transport(t) = s {
            if !t.transport.selected_candidate_pair_id.is_empty() {
                pair = by_id(&t.transport.selected_candidate_pair_id).or(pair);
            }
        }
    }
    if pair.is_none() {
        pair = stats.iter().find(|s| {
            matches!(s, RtcStats::CandidatePair(p) if p.candidate_pair.nominated
                && matches!(p.candidate_pair.state, Some(libwebrtc::stats::IceCandidatePairState::Succeeded)))
        });
    }
    let RtcStats::CandidatePair(pair) = pair? else { return None };
    let relay = |id: &str| match by_id(id) {
        Some(RtcStats::LocalCandidate(c)) => c.local_candidate.candidate_type == Some(IceCandidateType::Relay),
        Some(RtcStats::RemoteCandidate(c)) => c.remote_candidate.candidate_type == Some(IceCandidateType::Relay),
        _ => false,
    };
    Some(
        if relay(&pair.candidate_pair.local_candidate_id) || relay(&pair.candidate_pair.remote_candidate_id) {
            Route::Relay
        } else {
            Route::Direct
        },
    )
}

fn stat_id(s: &RtcStats) -> &str {
    match s {
        RtcStats::Transport(t) => &t.rtc.id,
        RtcStats::CandidatePair(p) => &p.rtc.id,
        RtcStats::LocalCandidate(c) => &c.rtc.id,
        RtcStats::RemoteCandidate(c) => &c.rtc.id,
        _ => "",
    }
}

impl Session {
    pub fn new(
        cfg: SessionConfig,
        factory: PeerConnectionFactory,
        media: Arc<LocalMedia>,
        shared: Arc<Shared>,
        commands: mpsc::UnboundedReceiver<Command>,
        runtime: tokio::runtime::Handle,
    ) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let media_changes = media.subscribe();
        let expires_at = cfg.expires_at;
        let host = cfg.host_start.as_ref().map(host::Host::new);
        let room_state = cfg.host_start.as_ref().map(|h| h.state.clone());
        let whiteboard = Whiteboard::new(&cfg.identity.id, &cfg.link.invite.room_id, cfg.link.invite.host_public.clone());
        Session {
            cfg,
            factory,
            media,
            shared,
            tx,
            rx,
            commands,
            media_changes,
            runtime,
            sink: None,
            proven: false,
            reauthenticating: false,
            certificate: None,
            authenticated: false,
            joined: false,
            signal_online: false,
            host_online: false,
            in_waiting_room: false,
            pending_peers: Vec::new(),
            peers: HashMap::new(),
            departed: HashSet::new(),
            revoked: HashSet::new(),
            room_state,
            ice_servers: None,
            next_generation: 0,
            stop: None,
            reconnect_at: None,
            reconnect_attempts: 0,
            expires_at,
            expiry_at: None,
            last_admin: None,
            can_invite: true,
            chat: ChatState::new(),
            mutes: HashMap::new(),
            mute_limit: RateLimit::new(30, 10_000),
            mute_toggle: false,
            joined_at: proto::now_ms(),
            local_muted: HashSet::new(),
            host,
            whiteboard,
        }
    }

    // ---------------------------------------------------------------- view helpers

    fn notify(&self, text: impl Into<String>) {
        let text = text.into();
        self.shared.update(|v| v.notify(text));
    }

    fn protocol_error(&self, text: impl Into<String>) {
        let text = text.into();
        self.shared.update(|v| {
            if v.errors.len() < 100 {
                v.errors.push(text);
            }
        });
    }

    fn set_status(&self, text: &str) {
        let text = text.to_owned();
        self.shared.update(|v| v.status = text);
    }

    fn leave_with(&mut self, reason: &str) {
        if self.stop.is_none() {
            self.stop = Some(Outcome { reason: reason.to_owned(), rejected: None });
        }
    }

    fn publish_flags(&self) {
        let (signal, auth, waiting, host, locked) =
            (self.signal_online, self.authenticated, self.in_waiting_room, self.host_online, self.locked());
        let chat_mode = self.room_state.as_ref().map(|s| s.chat_mode()).unwrap_or_default();
        let guest_link = if self.can_invite {
            proto::invite_url(&self.cfg.link.invite, &self.cfg.link.origin, false).ok()
        } else {
            None
        };
        self.shared.update(|v| {
            v.signal_online = signal;
            v.authenticated = auth;
            v.in_waiting_room = waiting;
            v.host_online = host;
            v.locked = locked;
            v.chat_mode = chat_mode;
            v.guest_link = guest_link;
        });
        let host = self.host_view();
        self.shared.update(|v| {
            v.host = host.is_some();
            match host {
                Some((link, waiting_room, unverified)) => {
                    v.host_link = Some(link);
                    v.waiting_room = waiting_room;
                    v.state_unverified = unverified;
                }
                None => {
                    v.host_link = None;
                    v.waiting_room = false;
                    v.state_unverified = false;
                }
            }
        });
    }

    fn locked(&self) -> bool {
        self.room_state.as_ref().is_some_and(|s| s.locked)
    }

    /// mesh.ts `publish()`: the participant list and the sending profile.
    fn publish(&mut self) {
        let microphone_on = self.media.state().microphone_on;
        let open = usize::from(microphone_on)
            + self.peers.values().filter(|p| p.infos.iter().any(|i| i.kind == StreamKind::Audio && !i.muted)).count();
        let room = Room { participants: self.peers.len() + 1, open_microphones: open, microphone_on };
        if self.media.update_room(room) {
            let ids: Vec<String> = self.peers.keys().cloned().collect();
            for id in ids {
                self.apply_quality(&id);
            }
        }
        let mut views: Vec<PeerView> = self
            .peers
            .iter()
            .map(|(id, p)| {
                let shown = |kind: StreamKind| p.infos.iter().filter(move |i| i.kind == kind);
                let camera_info = shown(StreamKind::Camera).find(|i| p.remote.get(&i.id).is_some_and(|r| r.video.is_some()));
                PeerView {
                    id: id.clone(),
                    name: p.admission.name.clone(),
                    role: p.admission.role,
                    status: p.status,
                    route: if p.status == PeerStatus::Connected { p.route } else { None },
                    microphone_on: p.infos.iter().any(|i| i.kind == StreamKind::Audio && !i.muted),
                    camera_on: p.infos.iter().any(|i| i.kind == StreamKind::Camera && !i.muted),
                    camera: camera_info.and_then(|i| p.remote.get(&i.id)).and_then(|r| r.video.clone()),
                    screens: shown(StreamKind::Screen)
                        .filter(|i| !i.muted)
                        .filter_map(|i| {
                            p.remote.get(&i.id).and_then(|r| r.video.clone()).map(|video| ScreenView {
                                label: format!("{} · {}", i.label, p.admission.name),
                                video,
                            })
                        })
                        .collect(),
                    level: p.level.clone(),
                    locally_muted: self.local_muted.contains(id),
                }
            })
            .collect();
        // Stable order: as the participants were admitted (by first appearance), then id.
        views.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        let host_online = self.host_online || views.iter().any(|p| p.role == Role::Host);
        self.shared.update(|v| {
            v.peers = views;
            v.host_online = host_online;
        });
    }

    fn publish_chat(&self) {
        let entries = self.chat.entries.clone();
        self.shared.update(|v| v.chat = entries);
    }

    // ---------------------------------------------------------------- relay socket

    async fn connect(&mut self) -> Result<SplitStream<Socket>, String> {
        let link = &self.cfg.link;
        let mut request = link.socket_url.as_str().into_client_request().map_err(|e| e.to_string())?;
        // The relay only accepts WebSockets from its configured origin (ALLOWED_ORIGIN).
        request
            .headers_mut()
            .insert("Origin", HeaderValue::from_str(&link.origin).map_err(|e| e.to_string())?);
        let host = request.uri().host().unwrap_or_default().trim_matches(['[', ']']).to_owned();
        let port = request.uri().port_u16().unwrap_or(if request.uri().scheme_str() == Some("wss") { 443 } else { 80 });
        let tcp = tokio::time::timeout(Duration::from_secs(10), connect_tcp(&host, port))
            .await
            .map_err(|_| "timeout".to_owned())?
            .map_err(|e| e.to_string())?;
        let (socket, _) = tokio::time::timeout(Duration::from_secs(10), tokio_tungstenite::client_async_tls(request, tcp))
            .await
            .map_err(|_| "timeout".to_owned())?
            .map_err(|e| e.to_string())?;
        let (mut sink, stream) = socket.split();
        self.proven = false;
        let mut auth = json!({
            "type": "auth",
            "peer": self.cfg.identity.id,
            "session": self.cfg.identity.session,
            "accessToken": self.cfg.link.invite.access_token,
            "password": self.cfg.password,
        });
        if let Some(certificate) = &self.certificate {
            let resume = proto::sign_renewal(&self.cfg.identity, &self.cfg.link.invite.room_id).map_err(|e| e.to_string())?;
            auth["certificate"] = certificate.clone().into();
            auth["resume"] = resume.into();
        }
        if self.is_host() {
            if let Some(token) = &self.cfg.link.invite.host_token {
                auth["hostToken"] = token.clone().into();
            }
            self.handover(&mut auth);
        }
        sink.send(Message::Text(auth.to_string().into())).await.map_err(|e| e.to_string())?;
        self.sink = Some(sink);
        Ok(stream)
    }

    async fn send(&mut self, message: Value) {
        if let Some(sink) = self.sink.as_mut() {
            let _ = sink.send(Message::Text(message.to_string().into())).await;
        }
    }

    /// Runs the call. Returns how it ended and the link (with an access token and secret a
    /// host command may have renewed) and, for a host, the room state to rejoin with.
    pub async fn run(mut self) -> (Outcome, Link, Option<HostStart>) {
        let mut admission_timer = tokio::time::interval(Duration::from_secs(5));
        let mut renewal_timer = tokio::time::interval(Duration::from_secs(90));
        let mut stats_timer = tokio::time::interval(Duration::from_secs(5));
        renewal_timer.tick().await;
        self.set_status("Verbindung wird aufgebaut …");
        let mut stream = match self.connect().await {
            Ok(stream) => {
                self.shared.update(|v| v.relay_connections += 1);
                Some(stream)
            }
            Err(_) => {
                self.set_status("Der Vermittlungsdienst ist gerade nicht erreichbar.");
                self.schedule_reconnect();
                None
            }
        };
        while self.stop.is_none() {
            let next_message = async {
                match stream.as_mut() {
                    Some(s) => s.next().await,
                    None => std::future::pending().await,
                }
            };
            let reconnect = async {
                match self.reconnect_at {
                    Some(at) => tokio::time::sleep_until(at.into()).await,
                    None => std::future::pending().await,
                }
            };
            let expiry = async {
                match self.expiry_at {
                    Some(at) => tokio::time::sleep_until(at.into()).await,
                    None => std::future::pending().await,
                }
            };
            let whiteboard_at = self.whiteboard.next_deadline();
            let whiteboard_due = async move {
                match whiteboard_at {
                    Some(at) => tokio::time::sleep(Duration::from_millis((at - proto::now_ms()).max(0) as u64)).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                message = next_message => match message {
                    Some(Ok(Message::Text(text))) => {
                        if text.len() <= 180_000 {
                            if let Err(error) = self.handle_server(text.as_str()).await {
                                self.protocol_error(format!("relay message rejected: {error}"));
                                self.notify("Eine ungültige Verbindungsnachricht wurde verworfen.");
                            }
                        }
                    }
                    Some(Ok(Message::Close(frame))) => {
                        let (code, reason) = frame
                            .map(|f| (u16::from(f.code), f.reason.to_string()))
                            .unwrap_or((1005, String::new()));
                        stream = None;
                        self.socket_closed(code, &reason);
                    }
                    Some(Ok(_)) => {}
                    Some(Err(_)) | None => {
                        stream = None;
                        self.socket_closed(1006, "");
                    }
                },
                Some(event) = self.rx.recv() => self.handle_event(event).await,
                Some(command) = self.commands.recv() => self.handle_command(command).await,
                Ok(()) = self.media_changes.changed() => self.sync_local(),
                _ = admission_timer.tick() => {
                    if !self.authenticated && self.signal_online {
                        self.request_admission().await;
                    }
                }
                _ = renewal_timer.tick() => self.renew().await,
                _ = stats_timer.tick() => self.collect_routes().await,
                _ = reconnect => {
                    self.reconnect_at = None;
                    match self.connect().await {
                        Ok(s) => {
                            stream = Some(s);
                            self.shared.update(|v| v.relay_connections += 1);
                        }
                        Err(_) => {
                            self.set_status("Der Vermittlungsdienst ist gerade nicht erreichbar.");
                            self.schedule_reconnect();
                        }
                    }
                }
                _ = expiry => self.leave_with("Die Konferenz ist abgelaufen."),
                _ = whiteboard_due => self.with_whiteboard(|wb, ctx, mesh| wb.tick(ctx, mesh)),
            }
        }
        let outcome = self.stop.clone().unwrap_or(Outcome { reason: LEFT_TEXT.into(), rejected: None });
        self.leave().await;
        let host = self.host.as_ref().map(|h| HostStart {
            state: self.room_state.clone().unwrap_or_default(),
            verified: h.unverified_version.is_none(),
        });
        (outcome, self.cfg.link.clone(), host)
    }

    fn socket_closed(&mut self, code: u16, reason: &str) {
        self.signal_online = false;
        self.proven = false;
        self.sink = None;
        self.publish_flags();
        if self.stop.is_some() {
            return;
        }
        // 1008 is a final rejection. Any other code, including 1013 for a socket the server
        // still holds open from before a network drop, leads to another attempt.
        // A connection without admission is closed when the host renews the access token.
        if code == 1013 && reason == "reauthenticate" {
            self.reauthenticating = true;
        }
        if code == 1008 && reason == "denied" {
            self.leave_with(DENIED_TEXT);
            return;
        }
        if code == 1008 {
            let status = "Der Zugang wurde abgewiesen. Bitte Einladung und Passwort prüfen.";
            self.set_status(status);
            if !self.joined {
                let error = {
                    let view = self.shared.view();
                    if view.error.is_empty() { status.to_owned() } else { view.error.clone() }
                };
                self.stop = Some(Outcome { reason: status.into(), rejected: Some(error) });
            }
            return;
        }
        self.set_status("Vermittlung unterbrochen. Bestehende Gespräche laufen weiter; Wiederverbindung …");
        self.schedule_reconnect();
    }

    fn schedule_reconnect(&mut self) {
        let delay = Duration::from_millis((1000u64 << self.reconnect_attempts.min(4)).min(15_000));
        self.reconnect_attempts += 1;
        self.reconnect_at = Some(Instant::now() + delay);
    }

    async fn handle_server(&mut self, text: &str) -> Result<(), String> {
        let message: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let field = |name: &str| message.get(name).and_then(Value::as_str).unwrap_or_default().to_owned();
        match field("type").as_str() {
            "hello" => {
                // First prove the session key on this connection; the relay accepts `ready`
                // and passes on what only admitted participants may receive only after this
                // proof (VC-POSSESSION, bound to this connection's challenge). Relays from
                // before this check send no challenge and need no proof.
                if let Some(challenge) = message.get("challenge").and_then(Value::as_str) {
                    let proof = proto::sign_possession(&self.cfg.identity, &self.cfg.link.invite.room_id, challenge)
                        .map_err(|e| e.to_string())?;
                    self.send(json!({ "type": "possession", "proof": proof })).await;
                }
                self.proven = true;
                self.reauthenticating = false;
                self.signal_online = true;
                self.reconnect_attempts = 0;
                self.host_online = self.is_host() || message.get("hostPeer").is_some_and(|h| !h.is_null());
                if self.is_host() {
                    // An older relay without version gets only commands signed from now on.
                    let version = message.get("version").and_then(Value::as_i64)
                        .unwrap_or_else(|| self.room_state.as_ref().map(|s| s.version).unwrap_or(0));
                    self.resume_admin(version).await;
                }
                for peer in message["peers"].as_array().into_iter().flatten() {
                    if let (Some(id), Some(certificate)) = (peer["id"].as_str(), peer["certificate"].as_str()) {
                        self.set_pending(id, certificate);
                    }
                }
                if self.ice_servers.is_none() {
                    match proto::check_ice_servers(&message["iceServers"]) {
                        Ok(servers) => self.ice_servers = Some(servers),
                        Err(e) => {
                            // The browser refuses the whole mesh; so does this client.
                            self.stop = Some(Outcome { reason: e.to_string(), rejected: Some(e.to_string()) });
                            return Err(e.to_string());
                        }
                    }
                }
                self.publish_flags();
                if self.is_host() {
                    return self.host_certificate().await;
                }
                match self.certificate.clone() {
                    Some(certificate) => {
                        let link = &self.cfg.link;
                        if proto::verify_admission(&certificate, &link.invite.host_public, &link.invite.room_id).is_ok() {
                            self.install_certificate(&certificate).await?;
                        } else {
                            self.request_admission().await;
                        }
                    }
                    None => self.request_admission().await,
                }
            }
            "certificate" => self.install_certificate(&field("certificate")).await?,
            "admit" if self.is_host() => self.host_admit_request(&field("from"), &field("proof")).await?,
            "renew" if self.is_host() => {
                self.host_renew_request(&field("from"), &field("token"), &field("certificate")).await?
            }
            "waiting" => {
                if !self.authenticated && !self.is_host() {
                    self.in_waiting_room = true;
                    self.set_status(WAITING_TEXT);
                    self.publish_flags();
                }
            }
            "peer" => {
                self.set_pending(&field("id"), &field("certificate"));
                if self.authenticated {
                    self.add_pending_peers().await;
                }
            }
            "signal" => {
                if self.authenticated {
                    self.receive(&field("from"), &field("certificate"), &field("token")).await;
                }
            }
            "host-available" => {
                self.host_online = true;
                self.publish_flags();
                if !self.authenticated {
                    self.request_admission().await;
                } else {
                    self.renew().await;
                }
            }
            "left" => {
                let id = field("id");
                self.pending_peers.retain(|(p, _)| *p != id);
                self.drop_waiting(&id);
                // A peer whose media path is up may only have lost its signaling socket and
                // stays; one still connecting can never finish without signaling.
                if self.peers.get(&id).is_some_and(|p| p.status != PeerStatus::Connected) {
                    self.remove_peer(&id);
                }
                self.host_online = self.is_host() || self.peers.iter().any(|(pid, p)| p.admission.role == Role::Host && *pid != id);
                self.publish();
                self.publish_flags();
            }
            "admin" => {
                // The relay passes on only commands it has applied.
                if self.is_host() {
                    let invite = &self.cfg.link.invite;
                    if let Ok(command) = proto::verify_admin(&field("token"), &invite.host_public, &invite.room_id) {
                        self.server_has(command.state.version);
                    }
                }
                self.accept_admin(&field("token"), None).await?
            }
            "ended" => self.leave_with("Die Konferenz ist abgelaufen."),
            "error" => match field("code").as_str() {
                "expired" => self.leave_with("Diese Konferenz wurde beendet oder ist abgelaufen."),
                // The removed device does not receive the signed removal with the new token.
                "removed" => self.leave_with(REMOVED_TEXT),
                "denied" => self.leave_with(DENIED_TEXT),
                // The relay speaks a newer protocol than this client; only an update helps.
                "outdated" => self.leave_with(OUTDATED_TEXT),
                // Closed for a new access token and now refused: the invitation was renewed.
                "auth" if self.reauthenticating && !self.authenticated => {
                    self.notify(INVITE_RENEWED_TEXT);
                    self.shared.update(|v| v.error = INVITE_RENEWED_TEXT.to_owned());
                }
                _ => {
                    let text = crate::link::clean_message(&field("message"));
                    self.notify(text.clone());
                    if !self.authenticated {
                        self.shared.update(|v| v.error = text);
                    }
                }
            },
            _ => {}
        }
        Ok(())
    }

    fn set_pending(&mut self, id: &str, certificate: &str) {
        self.pending_peers.retain(|(p, _)| p != id);
        self.pending_peers.push((id.to_owned(), certificate.to_owned()));
    }

    async fn request_admission(&mut self) {
        if self.is_host() {
            return;
        }
        let status = if self.in_waiting_room {
            WAITING_TEXT
        } else if self.host_online {
            "Teilnahmeberechtigung wird geprüft …"
        } else {
            "Warte auf den Gastgeber. Bereits verbundene Teilnehmer können weiter sprechen."
        };
        self.set_status(status);
        if self.certificate.is_some() {
            if let Ok(token) = proto::sign_renewal(&self.cfg.identity, &self.cfg.link.invite.room_id) {
                self.send(json!({ "type": "renew", "token": token })).await;
            }
            if self.locked() {
                return;
            }
        }
        match proto::invitation_proof(&self.cfg.link.invite, &self.cfg.identity) {
            Ok(proof) => self.send(json!({ "type": "admit", "proof": proof })).await,
            Err(e) => self.protocol_error(format!("invitation proof failed: {e}")),
        }
    }

    async fn renew(&mut self) {
        if !self.signal_online || !self.authenticated {
            return;
        }
        if self.is_host() {
            if let Err(e) = self.host_certificate().await {
                self.protocol_error(format!("host certificate failed: {e}"));
            }
            return;
        }
        if let Ok(token) = proto::sign_renewal(&self.cfg.identity, &self.cfg.link.invite.room_id) {
            self.send(json!({ "type": "renew", "token": token })).await;
        }
    }

    async fn install_certificate(&mut self, certificate: &str) -> Result<(), String> {
        let link = &self.cfg.link;
        let admission = proto::verify_admission(certificate, &link.invite.host_public, &link.invite.room_id)
            .map_err(|e| e.to_string())?;
        let me = &self.cfg.identity;
        if admission.peer != me.id
            || admission.session != me.session
            || !admission.key.same_key(&me.public_key)
            || admission.role != self.role()
        {
            return Err("Der Zugangsschlüssel passt nicht zu diesem Gerät.".into());
        }
        self.apply_state(&admission.state)?;
        if self.stop.is_some() {
            return Ok(());
        }
        self.certificate = Some(certificate.to_owned());
        self.authenticated = true;
        self.in_waiting_room = false;
        if !self.joined {
            // Whoever is first in the room has the board. Everybody else asks for it once the
            // first data channels are open.
            self.whiteboard.begin_sync(!self.pending_peers.is_empty(), proto::now_ms());
            self.joined = true;
            self.joined_at = proto::now_ms();
        }
        self.set_status("");
        self.expires_at = if self.expires_at > 0 { self.expires_at.min(admission.room_expires_at) } else { admission.room_expires_at };
        let remaining = (self.expires_at - proto::now_ms()).max(0) as u64;
        self.expiry_at = Some(Instant::now() + Duration::from_millis(remaining));
        let expires_at = self.expires_at;
        self.shared.update(|v| {
            v.certificates += 1;
            v.error.clear();
            if let Some(room) = v.room.as_mut() {
                room.expires_at = expires_at;
            }
        });
        self.publish_flags();
        let ctx = self.wb_ctx();
        self.publish_whiteboard(&ctx);
        // A connection still waiting for its `hello` reports `ready` after its proof.
        if self.proven {
            self.send(json!({ "type": "ready", "certificate": certificate })).await;
        }
        self.add_pending_peers().await;
        Ok(())
    }

    async fn add_pending_peers(&mut self) {
        for (id, certificate) in std::mem::take(&mut self.pending_peers) {
            if self.revoked.contains(&id) {
                continue;
            }
            if let Err(e) = self.register(&certificate).await {
                self.protocol_error(format!("participant rejected: {e}"));
                self.notify("Ein nicht authentifizierter Teilnehmer wurde abgewiesen.");
            }
        }
    }

    // ---------------------------------------------------------------- room state

    /// `validateState(state)`.
    fn validate_state(&self, state: &RoomState) -> Result<bool, String> {
        let Some(current) = &self.room_state else { return Ok(true) };
        if state.version < current.version {
            return Ok(false);
        }
        // An unsigned state restored from the relay is no reference: a host-signed state of
        // the same or a newer version replaces it.
        if self.host.as_ref().is_some_and(|h| h.unverified_version.is_some()) {
            return Ok(true);
        }
        if current.revoked.iter().any(|id| !state.revoked.contains(id))
            || (state.version == current.version && !state.same(current))
        {
            return Err("Widersprüchlicher Konferenzzustand. Bitte den aktuellen Gastgeberlink verwenden.".into());
        }
        Ok(true)
    }

    /// `applyState(state)` / `adoptState(state)`.
    fn apply_state(&mut self, state: &RoomState) -> Result<(), String> {
        if !self.validate_state(state)? {
            return Ok(());
        }
        if let Some(host) = self.host.as_mut() {
            if host.unverified_version.is_some_and(|v| state.version > v) {
                host.unverified_version = None;
            }
        }
        self.room_state = Some(state.clone());
        self.revoked = state.revoked.iter().cloned().collect();
        let mut removed = false;
        for id in &state.revoked {
            if self.peers.contains_key(id) {
                self.remove_peer(id);
                removed = true;
            }
        }
        if removed {
            self.publish();
        }
        // Strokes of removed participants disappear; the mode may have changed.
        let revoked = self.revoked.clone();
        self.whiteboard.remove_authors(&revoked);
        self.with_whiteboard(|wb, ctx, mesh| wb.set_mode(ctx, mesh));
        self.publish_flags();
        if state.ended {
            self.leave_with("Der Gastgeber hat die Konferenz beendet.");
        } else if state.revoked.contains(&self.cfg.identity.id) {
            self.leave_with(REMOVED_TEXT);
        } else if state.media_mode() == proto::MediaMode::Sfu {
            // The host switched the room to the server mode (or admitted us into one): this
            // client only speaks P2P, so it leaves with an explanation instead of waiting.
            self.leave_with(crate::link::SFU_UNSUPPORTED);
        }
        Ok(())
    }

    /// `processAdmin(token, secret)`.
    async fn accept_admin(&mut self, token: &str, secret: Option<&str>) -> Result<(), String> {
        let link = &self.cfg.link;
        let command =
            proto::verify_admin(token, &link.invite.host_public, &link.invite.room_id).map_err(|e| e.to_string())?;
        if !self.validate_state(&command.state)? {
            return Ok(());
        }
        let fresh = self.room_state.as_ref().is_none_or(|s| command.state.version > s.version);
        let mut secret_changed = false;
        // A removal and a renewal without removal (`rotate`) both replace the access token
        // and the invitation secret; later reconnects must use the new token.
        let renews = matches!(command.action, proto::AdminAction::Remove | proto::AdminAction::Rotate);
        if renews && command.access_token.is_some() {
            if fresh {
                self.shared.update(|v| v.invite_renewals += 1);
            }
            self.cfg.link.invite.access_token = command.access_token.clone().unwrap_or_default();
            match (secret, &command.secret_hash) {
                (Some(secret), Some(hash)) if proto::js::is_token(secret) && proto::secret_hash(secret) == *hash => {
                    secret_changed = self.cfg.link.invite.secret != secret;
                    self.cfg.link.invite.secret = secret.to_owned();
                    self.can_invite = true;
                }
                _ if fresh => self.can_invite = false,
                _ => {}
            }
            self.last_admin = Some(LastAdmin {
                token: token.to_owned(),
                secret: self.can_invite.then(|| self.cfg.link.invite.secret.clone()),
                at: Instant::now(),
            });
        } else {
            self.last_admin = Some(LastAdmin { token: token.to_owned(), secret: None, at: Instant::now() });
        }
        self.apply_state(&command.state)?;
        if (fresh || secret_changed) && self.stop.is_none() {
            self.send_control(token, secret, None, command.target.as_deref());
        }
        self.publish_flags();
        Ok(())
    }

    /// mesh.ts `sendControl(token, secret, only, except)`.
    fn send_control(&self, token: &str, secret: Option<&str>, only: Option<&str>, except: Option<&str>) {
        let mut message = json!({ "type": "admin", "token": token });
        if let Some(secret) = secret {
            message["secret"] = secret.into();
        }
        let text = message.to_string();
        for (id, peer) in &self.peers {
            if only.is_some_and(|o| o != id) || except == Some(id.as_str()) || self.revoked.contains(id) {
                continue;
            }
            if let Some(channel) = peer.channel.as_ref().filter(|c| c.state() == DataChannelState::Open) {
                let _ = channel.send(text.as_bytes(), false);
            }
        }
    }

    // ---------------------------------------------------------------- mesh

    async fn register(&mut self, certificate: &str) -> Result<Option<String>, String> {
        let link = &self.cfg.link;
        let admission = proto::verify_admission(certificate, &link.invite.host_public, &link.invite.room_id)
            .map_err(|e| e.to_string())?;
        let id = admission.peer.clone();
        if id == self.cfg.identity.id
            || self.revoked.contains(&id)
            || self.departed.contains(&format!("{}:{}", id, admission.session))
            || admission.state.revoked.contains(&self.cfg.identity.id)
        {
            return Ok(None);
        }
        self.apply_state(&admission.state)?;
        if let Some(peer) = self.peers.get(&id) {
            if peer.admission.session != admission.session || !peer.admission.key.same_key(&admission.key) {
                self.remove_peer(&id);
            }
        }
        if let Some(peer) = self.peers.get_mut(&id) {
            if admission.iat >= peer.admission.iat {
                peer.admission = admission;
                peer.certificate = certificate.to_owned();
            }
            if peer.pc.is_none() && !peer.authenticated {
                self.send_signal(&id, Signal { hello: Some(true), ..Default::default() }).await;
            }
            return Ok(Some(id));
        }
        self.peers.insert(
            id.clone(),
            Peer {
                admission,
                certificate: certificate.to_owned(),
                pc: None,
                channel: None,
                generation: 0,
                authenticated: false,
                out_sequence: 0,
                in_sequence: 0,
                infos: Vec::new(),
                candidates: Vec::new(),
                making_offer: false,
                ignore_offer: false,
                setting_answer: false,
                remote_sdp: None,
                status: PeerStatus::Authenticating,
                restart_attempts: 0,
                senders: HashMap::new(),
                channel_open: false,
                route: None,
                remote: HashMap::new(),
                level: Arc::new(AudioLevel::default()),
            },
        );
        self.publish();
        self.send_signal(&id, Signal { hello: Some(true), ..Default::default() }).await;
        Ok(Some(id))
    }

    async fn send_signal(&mut self, id: &str, mut signal: Signal) {
        let Some(peer) = self.peers.get_mut(id) else { return };
        peer.out_sequence += 1;
        signal.room = self.cfg.link.invite.room_id.clone();
        signal.from = self.cfg.identity.id.clone();
        signal.to = peer.admission.peer.clone();
        signal.from_session = self.cfg.identity.session.clone();
        signal.to_session = peer.admission.session.clone();
        signal.sequence = peer.out_sequence;
        match proto::sign_signal(&self.cfg.identity, &signal) {
            Ok(token) => self.send(json!({ "type": "signal", "to": id, "token": token })).await,
            Err(_) => self.notify("Eine Verbindungsnachricht konnte nicht signiert werden."),
        }
    }

    async fn receive(&mut self, from: &str, certificate: &str, token: &str) {
        if !self.peers.contains_key(from) {
            match self.register(certificate).await {
                Ok(Some(id)) if id == from => {}
                Ok(_) => return,
                Err(e) => {
                    self.protocol_error(format!("unauthenticated participant rejected: {e}"));
                    self.notify("Ein nicht authentifizierter Teilnehmer wurde abgewiesen.");
                    return;
                }
            }
        }
        if self.revoked.contains(from) {
            return;
        }
        let rejected = "Eine nicht authentifizierte oder wiederholte Verbindungsnachricht wurde abgewiesen.";
        let peer = self.peers.get(from).expect("registered");
        let link = &self.cfg.link;
        let verified = proto::verify_signal(
            token,
            &peer.admission,
            &self.cfg.identity.id,
            &self.cfg.identity.session,
            &link.invite.room_id,
        );
        let message = match verified {
            Ok(v) if v.signal.sequence > peer.in_sequence => v.signal,
            Ok(_) => {
                self.protocol_error("replayed signal rejected");
                return self.notify(rejected);
            }
            Err(e) => {
                self.protocol_error(format!("unauthenticated signal rejected: {e}"));
                return self.notify(rejected);
            }
        };
        let now = proto::now_s();
        let peer = self.peers.get_mut(from).expect("registered");
        peer.in_sequence = message.sequence;
        if message.hello == Some(true) {
            if (peer.pc.is_none() || message.reset == Some(true)) && peer.admission.exp <= now {
                self.protocol_error("participant certificate must be renewed first");
                return self.notify(rejected);
            }
            if message.reset == Some(true) {
                self.close_connection(from);
            }
            let peer = self.peers.get_mut(from).expect("registered");
            if !peer.authenticated {
                peer.authenticated = true;
                self.send_signal(from, Signal { hello: Some(true), ..Default::default() }).await;
                if let Err(e) = self.create_connection(from) {
                    self.protocol_error(format!("peer connection failed: {e}"));
                }
                self.publish();
            }
            return;
        }
        if !peer.authenticated || peer.pc.is_none() {
            self.protocol_error("peer has not proven key possession");
            return self.notify(rejected);
        }
        let result = if let Some(description) = message.description {
            self.apply_description(from, description, message.streams.unwrap_or_default()).await
        } else if let Some(candidate) = message.candidate {
            let peer = self.peers.get_mut(from).expect("registered");
            if peer.remote_sdp.is_none() {
                if peer.candidates.len() < 64 {
                    peer.candidates.push(candidate);
                }
            } else {
                self.add_candidate(from, candidate).await;
            }
            Ok(())
        } else {
            Ok(())
        };
        if let Err(e) = result {
            let name = match self.peers.get_mut(from) {
                Some(peer) => {
                    peer.status = PeerStatus::Failed;
                    peer.admission.name.clone()
                }
                None => String::new(),
            };
            self.protocol_error(format!("direct connection failed: {e}"));
            self.publish();
            self.notify(format!("Die direkte Verbindung zu {name} konnte nicht aufgebaut werden."));
        }
    }

    async fn apply_description(
        &mut self,
        id: &str,
        description: SessionDescriptionInit,
        streams: Vec<StreamInfo>,
    ) -> Result<(), String> {
        let my_id = self.cfg.identity.id.clone();
        let peer = self.peers.get_mut(id).expect("registered");
        let pc = peer.pc.clone().expect("connection");
        let is_offer = description.kind == "offer";
        let ready_for_offer = !peer.making_offer && (pc.signaling_state() == SignalingState::Stable || peer.setting_answer);
        let collision = is_offer && !ready_for_offer;
        // The participant with the lower id is "impolite" and ignores colliding offers.
        peer.ignore_offer = my_id.as_str() < peer.admission.peer.as_str() && collision;
        if peer.ignore_offer {
            return Ok(());
        }
        let kind = if is_offer { SdpType::Offer } else { SdpType::Answer };
        if collision {
            // Polite side: roll back the own offer before accepting theirs (the browser's
            // implicit rollback in setRemoteDescription).
            let rollback = SessionDescription::parse("", SdpType::Rollback).map_err(|e| e.to_string())?;
            pc.set_local_description(rollback).await.map_err(|e| e.to_string())?;
        }
        let parsed = SessionDescription::parse(&description.sdp, kind).map_err(|e| e.to_string())?;
        peer.setting_answer = !is_offer;
        let applied = pc.set_remote_description(parsed).await;
        let peer = self.peers.get_mut(id).expect("registered");
        peer.setting_answer = false;
        applied.map_err(|e| e.to_string())?;
        peer.remote_sdp = Some(description.sdp.clone());
        peer.infos = streams;
        for candidate in std::mem::take(&mut peer.candidates) {
            self.add_candidate(id, candidate).await;
        }
        if is_offer {
            let answer = pc.create_answer(AnswerOptions::default()).await.map_err(|e| e.to_string())?;
            pc.set_local_description(answer.clone()).await.map_err(|e| e.to_string())?;
            let infos = self.media.infos();
            self.send_signal(
                id,
                Signal {
                    description: Some(SessionDescriptionInit { kind: "answer".into(), sdp: answer.to_string() }),
                    streams: Some(infos),
                    ..Default::default()
                },
            )
            .await;
        }
        self.publish();
        Ok(())
    }

    async fn add_candidate(&mut self, id: &str, candidate: IceCandidateInit) {
        let Some(peer) = self.peers.get(id) else { return };
        let (Some(pc), Some(sdp)) = (peer.pc.clone(), peer.remote_sdp.as_ref()) else { return };
        // Glare rollback and ICE restart may leave signed candidates from a previous ICE
        // generation in flight. They must not poison the accepted SDP exchange.
        let ufrag = candidate.username_fragment.clone().or_else(|| ufrag_of(&candidate.candidate));
        let current: Vec<&str> = sdp.lines().filter_map(|l| l.trim_end().strip_prefix("a=ice-ufrag:")).collect();
        if let Some(ufrag) = &ufrag {
            if !current.contains(&ufrag.as_str()) {
                return;
            }
        }
        let ignore = peer.ignore_offer;
        let parsed = IceCandidate::parse(
            candidate.sdp_mid.as_deref().unwrap_or("0"),
            candidate.sdp_mline_index.unwrap_or(0) as i32,
            &candidate.candidate,
        );
        let failed = match parsed {
            Ok(c) => pc.add_ice_candidate(c).await.is_err(),
            Err(_) => true,
        };
        if failed && !ignore && pc.connection_state() != PeerConnectionState::Closed {
            self.notify("Ein veralteter Verbindungskandidat wurde verworfen.");
        }
    }

    fn create_connection(&mut self, id: &str) -> Result<(), String> {
        let my_id = self.cfg.identity.id.clone();
        self.next_generation += 1;
        let generation = self.next_generation;
        let now = proto::now_s();
        let ice_servers: Vec<IceServer> = self
            .ice_servers
            .clone()
            .unwrap_or_default()
            .into_iter()
            .map(|s| IceServer { urls: s.urls, username: s.username, password: s.credential })
            .collect();
        let peer = self.peers.get_mut(id).expect("registered");
        if !peer.authenticated || self.revoked.contains(id) || peer.admission.exp <= now {
            return Err("Nicht authentifizierter Teilnehmer oder Teilnahmeberechtigung abgelaufen.".into());
        }
        if peer.pc.is_some() {
            return Ok(());
        }
        let mut config = RtcConfiguration::default();
        config.ice_servers = ice_servers;
        // Direct paths are preferred; a relay candidate is used only when none works.
        config.ice_transport_type = IceTransportsType::All;
        config.continual_gathering_policy = ContinualGatheringPolicy::GatherOnce;
        let pc = self.factory.create_peer_connection(config).map_err(|e| e.to_string())?;
        let tx = self.tx.clone();
        let p = id.to_owned();
        pc.on_ice_candidate(Some(Box::new(move |candidate: IceCandidate| {
            let text = candidate.candidate();
            let _ = tx.send(Event::Ice {
                peer: p.clone(),
                generation,
                candidate: IceCandidateInit {
                    username_fragment: ufrag_of(&text),
                    candidate: text,
                    sdp_mid: Some(candidate.sdp_mid()),
                    sdp_mline_index: Some(candidate.sdp_mline_index().max(0) as u32),
                },
            });
        })));
        let (tx, p) = (self.tx.clone(), id.to_owned());
        pc.on_negotiation_needed(Some(Box::new(move |_| {
            let _ = tx.send(Event::Negotiation { peer: p.clone(), generation });
        })));
        let (tx, p) = (self.tx.clone(), id.to_owned());
        pc.on_connection_state_change(Some(Box::new(move |state| {
            let _ = tx.send(Event::State { peer: p.clone(), generation, state });
        })));
        let (tx, p) = (self.tx.clone(), id.to_owned());
        pc.on_data_channel(Some(Box::new(move |channel| {
            let _ = tx.send(Event::Channel { peer: p.clone(), generation, channel });
        })));
        let (tx, p) = (self.tx.clone(), id.to_owned());
        pc.on_track(Some(Box::new(move |event| {
            let streams = event.streams.iter().map(|s| s.id()).collect();
            let _ = tx.send(Event::Track { peer: p.clone(), generation, track: event.track, streams });
        })));
        peer.pc = Some(pc.clone());
        peer.generation = generation;
        peer.status = PeerStatus::Connecting;
        if my_id.as_str() < id {
            let channel = pc
                .create_data_channel(CONTROL_LABEL, DataChannelInit { ordered: true, ..Default::default() })
                .map_err(|e| e.to_string())?;
            self.setup_channel(id, generation, channel);
        }
        self.sync_peer(id);
        Ok(())
    }

    /// mesh.ts `syncPeer(peer)`: attaches new local tracks, detaches ended ones, announces
    /// the media state and applies the sending limits.
    fn sync_peer(&mut self, id: &str) {
        let tracks = self.media.tracks();
        let Some(peer) = self.peers.get_mut(id) else { return };
        let (Some(pc), true) = (peer.pc.clone(), peer.authenticated) else { return };
        let mut active = HashSet::new();
        for (track, stream) in tracks {
            let track_id = match &track {
                MediaStreamTrack::Video(t) => t.id(),
                MediaStreamTrack::Audio(t) => t.id(),
            };
            active.insert(track_id.clone());
            if !peer.senders.contains_key(&track_id) {
                match pc.add_track(track, &[stream]) {
                    Ok(sender) => {
                        peer.senders.insert(track_id, sender);
                    }
                    Err(e) => self.shared.update(|v| v.errors.push(format!("add_track failed: {e}"))),
                }
            }
        }
        let gone: Vec<String> = peer.senders.keys().filter(|k| !active.contains(*k)).cloned().collect();
        for track_id in gone {
            if let Some(sender) = peer.senders.remove(&track_id) {
                let _ = pc.remove_track(sender);
            }
        }
        self.send_media_state(id);
        self.apply_quality(id);
    }

    fn sync_local(&mut self) {
        if self.media.state().microphone_on {
            self.shared.update(|v| v.mute_notice.clear());
        }
        let ids: Vec<String> = self.peers.keys().cloned().collect();
        for id in ids {
            self.sync_peer(&id);
        }
        self.publish();
    }

    /// mesh.ts `quality(peer)`: camera budget and frame rate from the profile, screen shares
    /// 1.2 Mbit/s at 10 frames/s, small audio budget.
    fn apply_quality(&mut self, id: &str) {
        let profile = self.media.profile();
        let camera = self.media.camera_track_id();
        let screens = self.media.screen_track_ids();
        let Some(peer) = self.peers.get(id) else { return };
        for (track_id, sender) in &peer.senders {
            let mut parameters = sender.parameters();
            if parameters.encodings.is_empty() {
                continue;
            }
            for encoding in parameters.encodings.iter_mut() {
                if *track_id == camera {
                    encoding.max_bitrate = Some(profile.bitrate);
                    encoding.max_framerate = Some(profile.frame_rate as f64);
                    encoding.scale_resolution_down_by = Some(1.0);
                } else if screens.contains(track_id) {
                    encoding.max_bitrate = Some(crate::screen::SCREEN_BITRATE);
                    encoding.max_framerate = Some(crate::screen::SCREEN_FPS as f64);
                } else {
                    encoding.max_bitrate = Some(AUDIO_BITRATE);
                }
            }
            // Some encoders apply limits only after negotiation; retried on connect/updates.
            let _ = sender.set_parameters(parameters);
        }
    }

    fn setup_channel(&mut self, id: &str, generation: u64, channel: DataChannel) {
        if channel.label() != CONTROL_LABEL {
            channel.close();
            return;
        }
        let (tx, p) = (self.tx.clone(), id.to_owned());
        channel.on_state_change(Some(Box::new(move |state| {
            let event = match state {
                DataChannelState::Open => Event::ChannelOpen { peer: p.clone(), generation },
                DataChannelState::Closed => Event::ChannelClosed { peer: p.clone(), generation },
                _ => return,
            };
            let _ = tx.send(event);
        })));
        let (tx, p) = (self.tx.clone(), id.to_owned());
        channel.on_message(Some(Box::new(move |buffer: DataBuffer| {
            // Invalid control messages never reach WebRTC or UI state.
            if !buffer.binary && buffer.data.len() <= 100_000 {
                if let Ok(text) = std::str::from_utf8(buffer.data) {
                    let _ = tx.send(Event::ChannelMessage { peer: p.clone(), generation, text: text.to_owned() });
                }
            }
        })));
        let open = channel.state() == DataChannelState::Open;
        if let Some(peer) = self.peers.get_mut(id) {
            peer.channel = Some(channel);
            peer.channel_open = false;
        }
        if open {
            let _ = self.tx.send(Event::ChannelOpen { peer: id.to_owned(), generation });
        }
    }

    fn send_media_state(&self, id: &str) {
        if let Some(channel) = self.peers.get(id).and_then(|p| p.channel.as_ref()) {
            if channel.state() == DataChannelState::Open {
                let message = json!({ "type": "media", "streams": self.media.infos() }).to_string();
                let _ = channel.send(message.as_bytes(), false);
            }
        }
    }

    async fn handle_event(&mut self, event: Event) {
        let (id, generation) = {
            let (id, generation) = event.key();
            (id.to_owned(), generation)
        };
        // Events of a closed or replaced connection are stale.
        if self.peers.get(&id).is_none_or(|p| p.generation != generation || p.pc.is_none()) {
            return;
        }
        match event {
            Event::Ice { candidate, .. } => {
                self.send_signal(&id, Signal { candidate: Some(candidate), ..Default::default() }).await;
            }
            Event::Negotiation { .. } => {
                if self.negotiate(&id).await.is_err() {
                    self.notify("Die Medienverbindung konnte nicht neu ausgehandelt werden.");
                }
            }
            Event::State { state, .. } => self.connection_state(&id, generation, state),
            Event::Channel { channel, .. } => self.setup_channel(&id, generation, channel),
            Event::ChannelOpen { .. } => {
                // The state callback and the check in setup_channel may both report "open".
                match self.peers.get_mut(&id) {
                    Some(peer) if !peer.channel_open => peer.channel_open = true,
                    _ => return,
                }
                self.send_media_state(&id);
                self.control_ready(&id);
            }
            Event::ChannelClosed { .. } => {
                if let Some(peer) = self.peers.get_mut(&id) {
                    peer.channel_open = false;
                }
            }
            Event::ChannelMessage { text, .. } => self.control_message(&id, &text).await,
            Event::Track { track, streams, .. } => self.remote_track(&id, track, streams),
            Event::RestartIce { .. } => {
                if let Some(pc) = self.peers.get(&id).and_then(|p| p.pc.clone()) {
                    if pc.connection_state() == PeerConnectionState::Failed {
                        pc.restart_ice();
                    }
                }
            }
            Event::DisconnectTimeout { .. } => {
                if let Some(peer) = self.peers.get_mut(&id) {
                    if let Some(pc) = peer.pc.clone() {
                        if pc.connection_state() == PeerConnectionState::Disconnected {
                            pc.restart_ice();
                            peer.status = PeerStatus::Failed;
                            self.publish();
                        }
                    }
                }
            }
        }
    }

    /// A data channel to `id` has opened, for the first time or after a dropped connection:
    /// a recent host command is passed on (conference.ts `controlReady`).
    fn control_ready(&mut self, id: &str) {
        if let Some(last) = &self.last_admin {
            if last.at.elapsed() < Duration::from_secs(40) {
                self.send_control(&last.token, last.secret.as_deref(), Some(id), None);
            }
        }
        // The participant gets this device's own strokes, and a newcomer asks for the board.
        self.with_whiteboard(|wb, ctx, mesh| wb.control_ready(ctx, mesh, id));
    }

    async fn negotiate(&mut self, id: &str) -> Result<(), String> {
        let my_id = self.cfg.identity.id.clone();
        let peer = self.peers.get_mut(id).expect("registered");
        let pc = peer.pc.clone().expect("connection");
        if pc.signaling_state() != SignalingState::Stable || pc.connection_state() == PeerConnectionState::Closed {
            return Ok(());
        }
        // Deterministic initial offerer avoids rolling back newly added transceivers. Later
        // simultaneous changes use perfect negotiation.
        if peer.remote_sdp.is_none() && my_id.as_str() > id {
            return Ok(());
        }
        peer.making_offer = true;
        let options = OfferOptions { ice_restart: false, offer_to_receive_audio: None, offer_to_receive_video: None };
        let result = async {
            let offer = pc.create_offer(options).await.map_err(|e| e.to_string())?;
            pc.set_local_description(offer.clone()).await.map_err(|e| e.to_string())?;
            Ok::<_, String>(offer)
        }
        .await;
        if let Some(peer) = self.peers.get_mut(id) {
            peer.making_offer = false;
        }
        let offer = result?;
        let infos = self.media.infos();
        self.send_signal(
            id,
            Signal {
                description: Some(SessionDescriptionInit { kind: "offer".into(), sdp: offer.to_string() }),
                streams: Some(infos),
                ..Default::default()
            },
        )
        .await;
        Ok(())
    }

    fn connection_state(&mut self, id: &str, generation: u64, state: PeerConnectionState) {
        let Some(peer) = self.peers.get_mut(id) else { return };
        peer.status = match state {
            PeerConnectionState::Connected => PeerStatus::Connected,
            PeerConnectionState::Failed => PeerStatus::Failed,
            PeerConnectionState::Disconnected => PeerStatus::Disconnected,
            _ => PeerStatus::Connecting,
        };
        if state == PeerConnectionState::Connected {
            peer.restart_attempts = 0;
        }
        if state == PeerConnectionState::Failed && peer.restart_attempts < 2 {
            peer.restart_attempts += 1;
            let (tx, p, delay) = (self.tx.clone(), id.to_owned(), 1500 * peer.restart_attempts as u64);
            self.runtime.spawn(async move {
                tokio::time::sleep(Duration::from_millis(delay)).await;
                let _ = tx.send(Event::RestartIce { peer: p, generation });
            });
        }
        if state == PeerConnectionState::Disconnected {
            let (tx, p) = (self.tx.clone(), id.to_owned());
            self.runtime.spawn(async move {
                tokio::time::sleep(Duration::from_secs(8)).await;
                let _ = tx.send(Event::DisconnectTimeout { peer: p, generation });
            });
        }
        if state == PeerConnectionState::Connected {
            self.apply_quality(id);
        }
        self.publish();
    }

    async fn control_message(&mut self, id: &str, text: &str) {
        let Ok(m) = serde_json::from_str::<Value>(text) else { return };
        let revoked = self.revoked.contains(id);
        match m["type"].as_str() {
            Some("media") => {
                if let Some(infos) = parse_media(&m) {
                    if let Some(peer) = self.peers.get_mut(id) {
                        peer.infos = infos;
                    }
                    self.publish();
                }
            }
            Some("admin") => {
                if let Some(token) = m["token"].as_str() {
                    let (token, secret) = (token.to_owned(), m["secret"].as_str().map(str::to_owned));
                    if let Err(e) = self.accept_admin(&token, secret.as_deref()).await {
                        self.protocol_error(format!("invalid host command rejected: {e}"));
                        self.notify("Eine ungültige Gastgebernachricht wurde abgewiesen.");
                    }
                }
            }
            Some("chat") if !revoked => self.receive_chat(id, &m),
            Some("chat-delete") => {
                if let Some(token) = m["token"].as_str().filter(|t| t.len() < 8000) {
                    let token = token.to_owned();
                    self.receive_chat_deletion(&token, id);
                }
            }
            Some("mute") if !revoked => {
                let keys: HashSet<&str> = m.as_object().map(|o| o.keys().map(String::as_str).collect()).unwrap_or_default();
                if keys == HashSet::from(["type", "token"]) {
                    if let Some(token) = m["token"].as_str().filter(|t| t.len() < 4000) {
                        let token = token.to_owned();
                        self.receive_mute(id, &token);
                    }
                }
            }
            Some("leave") => {
                if let Some(peer) = self.peers.get(id) {
                    self.departed.insert(format!("{}:{}", peer.admission.peer, peer.admission.session));
                }
                self.remove_peer(id);
                self.publish();
            }
            // Whiteboard messages; the author is the channel's admitted peer, never a field.
            Some(kind) if kind.starts_with("wb-") && !revoked => {
                let Some(role) = self.peers.get(id).map(|p| p.admission.role) else { return };
                self.with_whiteboard(|wb, ctx, mesh| wb.receive(ctx, mesh, id, role, &m));
            }
            _ => {}
        }
    }

    fn remote_track(&mut self, id: &str, track: MediaStreamTrack, streams: Vec<String>) {
        let local_muted = self.local_muted.contains(id);
        let Some(peer) = self.peers.get_mut(id) else { return };
        let stream_id = streams.first().cloned().unwrap_or_else(|| match &track {
            MediaStreamTrack::Video(t) => t.id(),
            MediaStreamTrack::Audio(t) => t.id(),
        });
        let entry = peer.remote.entry(stream_id).or_insert(RemoteMedia { video: None, audio: None });
        let repaint = self.shared.repaint.clone();
        match track {
            MediaStreamTrack::Video(video) => {
                let slot = VideoSlot::new();
                entry.video = Some(slot.clone());
                self.runtime.spawn(async move {
                    let mut frames = NativeVideoStream::new(video);
                    while let Some(frame) = frames.next().await {
                        let i420 = frame.buffer.to_i420();
                        slot.publish(YuvFrame::from_i420(&i420));
                        repaint();
                    }
                });
            }
            MediaStreamTrack::Audio(audio) => {
                if local_muted {
                    audio.set_enabled(false);
                }
                entry.audio = Some(audio.clone());
                let level = peer.level.clone();
                self.runtime.spawn(async move {
                    // A 16 kHz mono copy for the speaking indicator only; playout runs inside
                    // WebRTC's audio device module.
                    let mut frames = NativeAudioStream::new(audio, 16_000, 1);
                    let mut smoothed = 0f32;
                    while let Some(frame) = frames.next().await {
                        let samples = &frame.data;
                        let energy: u64 = samples.iter().map(|s| s.unsigned_abs() as u64).sum();
                        let rms = if samples.is_empty() {
                            0.0
                        } else {
                            (samples.iter().map(|&s| (s as f32 / 32768.0).powi(2)).sum::<f32>() / samples.len() as f32).sqrt()
                        };
                        smoothed = if rms > smoothed { rms } else { smoothed * 0.9 + rms * 0.1 };
                        level.set(smoothed);
                        level.frames.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        level.energy.fetch_add(energy / 1000, std::sync::atomic::Ordering::Relaxed);
                    }
                    level.set(0.0);
                });
            }
        }
        self.publish();
    }

    fn close_connection(&mut self, id: &str) {
        let Some(peer) = self.peers.get_mut(id) else { return };
        if let Some(channel) = peer.channel.take() {
            channel.on_state_change(None);
            channel.on_message(None);
            channel.close();
        }
        if let Some(pc) = peer.pc.take() {
            pc.on_connection_state_change(None);
            pc.on_negotiation_needed(None);
            pc.on_ice_candidate(None);
            pc.on_track(None);
            pc.on_data_channel(None);
            pc.close();
        }
        peer.route = None;
        peer.senders.clear();
        peer.remote.clear();
        peer.channel_open = false;
        peer.authenticated = false;
        peer.candidates.clear();
        peer.remote_sdp = None;
        peer.level.set(0.0);
    }

    fn remove_peer(&mut self, id: &str) {
        self.close_connection(id);
        self.peers.remove(id);
    }

    /// mesh.ts `retry()`.
    async fn retry(&mut self) {
        let ids: Vec<String> = self
            .peers
            .iter()
            .filter(|(_, p)| matches!(p.status, PeerStatus::Failed | PeerStatus::Disconnected))
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            self.close_connection(&id);
            self.send_signal(&id, Signal { hello: Some(true), reset: Some(true), ..Default::default() }).await;
        }
        self.publish();
    }

    /// mesh.ts `collectStats()`: connection routes, and the network statistics that the
    /// "auto" sending resolution reacts to (a change goes to every sender).
    async fn collect_routes(&mut self) {
        let mut changed = false;
        let pcs: Vec<(String, PeerConnection)> =
            self.peers.iter().filter_map(|(id, p)| p.pc.clone().map(|pc| (id.clone(), pc))).collect();
        let camera = self.media.camera_track_id();
        let mut sample = quality::NetworkSample::default();
        for (id, pc) in pcs {
            let Ok(stats) = pc.get_stats().await else { continue };
            sample.merge(&quality::network_sample(&stats, &camera));
            let route = route_of(&stats);
            if let Some(peer) = self.peers.get_mut(&id) {
                if peer.route != route {
                    peer.route = route;
                    changed = true;
                }
            }
        }
        sample.peers = self.peers.values().filter(|p| p.status == PeerStatus::Connected).count();
        if self.media.observe(sample) {
            let ids: Vec<String> = self.peers.keys().cloned().collect();
            for id in ids {
                self.apply_quality(&id);
            }
        }
        if changed {
            self.publish();
        }
    }

    // ---------------------------------------------------------------- chat

    /// The participants with an open, authenticated data channel.
    fn reachable(&self) -> usize {
        self.peers
            .iter()
            .filter(|(id, p)| !self.revoked.contains(*id) && p.channel.as_ref().is_some_and(|c| c.state() == DataChannelState::Open))
            .count()
    }

    /// mesh.ts `broadcast(message, except)`.
    fn broadcast(&self, message: &Value, except: Option<&str>) -> usize {
        let data = message.to_string();
        let mut sent = 0;
        for (id, peer) in &self.peers {
            if except == Some(id.as_str()) || self.revoked.contains(id) {
                continue;
            }
            if let Some(channel) = peer.channel.as_ref().filter(|c| c.state() == DataChannelState::Open) {
                if channel.send(data.as_bytes(), false).is_ok() {
                    sent += 1;
                }
            }
        }
        sent
    }

    fn add_chat(&mut self, entry: ChatEntry) {
        self.chat.keys.insert(entry.key.clone());
        self.chat.entries.push(entry);
        let excess = self.chat.entries.len().saturating_sub(chat::CHAT_HISTORY);
        for old in self.chat.entries.drain(..excess) {
            self.chat.keys.remove(&old.key);
        }
        self.publish_chat();
    }

    /// conference.ts `sendChat(text)`. Returns false if nothing was sent; the interface then
    /// keeps the draft.
    fn send_chat(&mut self, text: &str) -> bool {
        if !self.authenticated || self.stop.is_some() {
            return false;
        }
        let Some(clean) = chat::clean_chat_text(text) else { return false };
        let mode = self.room_state.as_ref().map(|s| s.chat_mode()).unwrap_or_default();
        if !chat::may_chat(mode, self.role()) {
            self.notify(if mode == proto::ChatMode::Off {
                "Der Chat ist ausgeschaltet."
            } else {
                "Nur der Gastgeber kann gerade schreiben."
            });
            return false;
        }
        if self.reachable() == 0 {
            self.notify(UNREACHABLE_TEXT);
            return false;
        }
        if !self.chat.send_limit.allow("self", proto::now_ms()) {
            self.notify("Bitte etwas langsamer schreiben. Die Nachricht wurde nicht gesendet.");
            return false;
        }
        let message = ChatPayload::new(uuid::Uuid::new_v4().to_string(), proto::now_ms(), clean.clone());
        if self.broadcast(&serde_json::to_value(&message).unwrap_or_default(), None) == 0 {
            self.notify(UNREACHABLE_TEXT);
            return false;
        }
        self.add_chat(ChatEntry {
            key: format!("{}:{}", self.cfg.identity.id, message.id),
            id: message.id,
            from: self.cfg.identity.id.clone(),
            name: self.cfg.identity.name.clone(),
            host: self.is_host(),
            own: true,
            at: message.sent_at,
            text: clean,
            deleted: false,
        });
        true
    }

    /// conference.ts `receiveChat(sender, value)`: every receiver enforces the host-signed
    /// chat mode and its own per-sender limit; name and role come from the admission.
    fn receive_chat(&mut self, id: &str, value: &Value) {
        let Some(peer) = self.peers.get(id) else { return };
        let (name, role) = (peer.admission.name.clone(), peer.admission.role);
        if self.stop.is_some() || self.revoked.contains(id) {
            return;
        }
        let mode = self.room_state.as_ref().map(|s| s.chat_mode()).unwrap_or_default();
        if !chat::may_chat(mode, role) {
            return;
        }
        let now = proto::now_ms();
        if !self.chat.receive_limit.allow(id, now) {
            return;
        }
        let Some(message) = chat::parse_chat_payload(value) else { return };
        let key = format!("{id}:{}", message.id);
        if self.chat.keys.contains(&key) {
            return;
        }
        let deleted = self.chat.is_deleted(&key);
        let host = role == Role::Host;
        let at = if (message.sent_at - now).abs() <= 120_000 { message.sent_at } else { now };
        self.add_chat(ChatEntry {
            key,
            id: message.id,
            from: id.to_owned(),
            name: name.clone(),
            host,
            own: false,
            at,
            text: if deleted { String::new() } else { message.text.clone() },
            deleted,
        });
        if deleted {
            return;
        }
        let excerpt: String = if message.text.chars().count() > 200 {
            format!("{} …", message.text.chars().take(200).collect::<String>())
        } else {
            message.text
        };
        let announcement = format!("{}{name}: {excerpt}", if host { "Gastgeber " } else { "" });
        self.shared.update(|v| {
            v.chat_incoming += 1;
            v.chat_announcement = announcement;
        });
    }

    /// conference.ts `receiveChatDeletion(token, from)`.
    fn receive_chat_deletion(&mut self, token: &str, from: &str) {
        if self.stop.is_some() || !self.chat.deletion_limit.allow(from, proto::now_ms()) {
            return;
        }
        let link = &self.cfg.link;
        let target = match proto::verify_chat_deletion(token, &link.invite.host_public, &link.invite.room_id) {
            Ok(target) => target,
            Err(_) => {
                self.notify("Eine ungültige Gastgebernachricht wurde abgewiesen.");
                return;
            }
        };
        let key = format!("{}:{}", target.peer, target.message);
        if self.chat.is_deleted(&key) {
            return;
        }
        self.mark_chat_deleted(&key);
        // Pass it on once, for participants without a direct connection to the host.
        self.broadcast(&json!({ "type": "chat-delete", "token": token }), Some(from));
    }

    /// conference.ts `markDeleted(key)`.
    fn mark_chat_deleted(&mut self, key: &str) {
        let key = key.to_owned();
        self.chat.deleted.push_back(key.clone());
        while self.chat.deleted.len() > 2 * chat::CHAT_HISTORY {
            self.chat.deleted.pop_front();
        }
        let mut changed = false;
        for entry in self.chat.entries.iter_mut().filter(|e| e.key == key) {
            entry.text.clear();
            entry.deleted = true;
            changed = true;
        }
        if changed {
            self.publish_chat();
        }
    }

    /// mesh.ts `sendTo(id, message)`: over this participant's open control channel only.
    fn send_to(&self, id: &str, message: &Value) -> bool {
        if self.revoked.contains(id) {
            return false;
        }
        let Some(channel) = self.peers.get(id).and_then(|p| p.channel.as_ref()) else { return false };
        channel.state() == DataChannelState::Open && channel.send(message.to_string().as_bytes(), false).is_ok()
    }

    // ---------------------------------------------------------------- mute requests

    /// conference.ts `receiveMute(sender, token)`: acts only on a request that came over the
    /// host's own channel, carries the host's signature for this room and this device, has
    /// not expired and was not seen before. Anything else is ignored silently.
    fn receive_mute(&mut self, id: &str, token: &str) {
        let Some(peer) = self.peers.get(id) else { return };
        if self.stop.is_some() || peer.admission.role != Role::Host || self.revoked.contains(id) {
            return;
        }
        if !self.mute_limit.allow(id, proto::now_ms()) {
            return;
        }
        let link = &self.cfg.link;
        let Ok(request) = proto::verify_mute(
            token,
            &link.invite.host_public,
            &link.invite.room_id,
            &self.cfg.identity.id,
            &self.cfg.identity.session,
        ) else {
            return;
        };
        let now = proto::now_ms();
        self.mutes.retain(|_, expires| *expires >= now - 10_000);
        if self.mutes.contains_key(&request.id) {
            return;
        }
        self.mutes.insert(request.id.clone(), request.expires_at);
        // A request for everyone that was signed before this device joined is not meant for it.
        if request.scope == MuteScope::All && request.issued_at < self.joined_at - CLOCK_MARGIN_MS {
            return;
        }
        if request.issued_at < self.joined_at - CLOCK_MARGIN_MS {
            return;
        }
        if !self.media.state().microphone_on {
            return;
        }
        self.media.set_microphone(false, None);
        // A repeated text is announced again thanks to an alternating invisible space.
        self.mute_toggle = !self.mute_toggle;
        let notice = if self.mute_toggle { MUTED_TEXT.to_owned() } else { format!("{MUTED_TEXT}\u{a0}") };
        self.shared.update(|v| v.mute_notice = notice);
    }

    // ---------------------------------------------------------------- commands

    async fn handle_command(&mut self, command: Command) {
        match command {
            Command::SendChat { request, text } => {
                let ok = self.send_chat(&text);
                self.shared.update(|v| v.chat_sent = Some((request, ok)));
            }
            Command::LocalMute(id) => {
                let muted = !self.local_muted.remove(&id);
                if muted {
                    self.local_muted.insert(id.clone());
                }
                if let Some(peer) = self.peers.get(&id) {
                    for media in peer.remote.values() {
                        if let Some(audio) = &media.audio {
                            audio.set_enabled(!muted);
                        }
                    }
                }
                self.publish();
            }
            Command::RetryConnections => self.retry().await,
            Command::DismissMuteNotice => self.shared.update(|v| v.mute_notice.clear()),
            Command::Leave => self.leave_with(LEFT_TEXT),
            Command::Host(command) => self.host_command(command).await,
            Command::WhiteboardBegin { color, width, x, y } => {
                self.with_whiteboard(|wb, ctx, mesh| wb.begin_stroke(ctx, mesh, color, width, x, y));
            }
            Command::WhiteboardExtend(points) => self.with_whiteboard(|wb, ctx, mesh| {
                for (x, y) in points {
                    wb.extend_stroke(ctx, mesh, x, y);
                }
            }),
            Command::WhiteboardEnd => self.with_whiteboard(|wb, ctx, mesh| wb.end_stroke(ctx, mesh)),
            Command::WhiteboardUndo => {
                self.with_whiteboard(|wb, ctx, mesh| wb.undo(ctx, mesh));
            }
            Command::WhiteboardErase { x, y } => {
                self.with_whiteboard(|wb, ctx, mesh| wb.erase_at(ctx, mesh, x, y));
            }
            Command::WhiteboardClear => {
                let invite = self.cfg.link.invite.clone();
                if let Err(error) = self.with_whiteboard(|wb, ctx, mesh| wb.clear_all(ctx, mesh, &invite)) {
                    self.notify(error);
                }
            }
            Command::WhiteboardSendUnchecked(message) => {
                self.with_whiteboard(|wb, _, mesh| wb.send_unchecked(mesh, &message));
            }
        }
    }

    async fn leave(&mut self) {
        self.whiteboard.stop();
        // conference.ts announces the departure on every open control channel.
        let announced = self.broadcast(&json!({ "type": "leave" }), None) > 0;
        if announced {
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        let ids: Vec<String> = self.peers.keys().cloned().collect();
        for id in ids {
            self.close_connection(&id);
        }
        self.peers.clear();
        if let Some(mut sink) = self.sink.take() {
            let _ = sink.send(Message::Close(None)).await;
        }
        self.shared.update(|v| {
            v.peers.clear();
            v.signal_online = false;
            v.authenticated = false;
            v.in_waiting_room = false;
        });
    }
}

// -------------------------------------------------------------------- whiteboard

impl Session {
    /// What the whiteboard needs to know about the call right now.
    fn wb_ctx(&self) -> whiteboard::Ctx {
        whiteboard::Ctx {
            now: proto::now_ms(),
            mode: self.room_state.as_ref().map(|s| s.whiteboard_mode()).unwrap_or_default(),
            // A host session clears and answers snapshot requests like the browser host.
            role: self.role(),
            admitted: self.authenticated,
            stopped: self.stop.is_some(),
            joined: self.joined,
        }
    }

    /// Runs `f` on the whiteboard with the current call and publishes what changed.
    fn with_whiteboard<R>(
        &mut self,
        f: impl FnOnce(&mut Whiteboard, &whiteboard::Ctx, &mut dyn whiteboard::Mesh) -> R,
    ) -> R {
        let ctx = self.wb_ctx();
        let mut mesh = WhiteboardMesh { peers: &self.peers, revoked: &self.revoked };
        let result = f(&mut self.whiteboard, &ctx, &mut mesh);
        self.publish_whiteboard(&ctx);
        result
    }

    fn publish_whiteboard(&mut self, ctx: &whiteboard::Ctx) {
        let notices = self.whiteboard.take_notices();
        let view = self.whiteboard.take_view(ctx);
        if notices.is_empty() && view.is_none() {
            return;
        }
        self.shared.update(|v| {
            for notice in notices {
                v.notify(notice);
            }
            if let Some(view) = view {
                v.whiteboard = view;
            }
        });
    }
}

/// The session's direct connections as the whiteboard sees them (mesh.ts `openPeers`,
/// `sendTo`, `broadcast`).
struct WhiteboardMesh<'a> {
    peers: &'a HashMap<String, Peer>,
    revoked: &'a HashSet<String>,
}

impl WhiteboardMesh<'_> {
    fn channel(&self, id: &str) -> Option<&DataChannel> {
        if self.revoked.contains(id) {
            return None;
        }
        self.peers.get(id)?.channel.as_ref().filter(|c| c.state() == DataChannelState::Open)
    }
}

impl whiteboard::Mesh for WhiteboardMesh<'_> {
    fn open_peers(&self) -> Vec<(String, Role)> {
        self.peers
            .iter()
            .filter(|(id, _)| self.channel(id).is_some())
            .map(|(id, p)| (id.clone(), p.admission.role))
            .collect()
    }
    fn is_known(&self, peer: &str) -> bool {
        self.peers.contains_key(peer)
    }
    fn is_revoked(&self, peer: &str) -> bool {
        self.revoked.contains(peer)
    }
    fn send_to(&mut self, peer: &str, message: &Value) -> bool {
        self.channel(peer).is_some_and(|c| c.send(message.to_string().as_bytes(), false).is_ok())
    }
    fn broadcast(&mut self, message: &Value, except: Option<&str>) -> usize {
        let data = message.to_string();
        self.peers
            .keys()
            .filter(|id| except != Some(id.as_str()))
            .filter_map(|id| self.channel(id))
            .filter(|c| c.send(data.as_bytes(), false).is_ok())
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_messages_are_validated_like_mesh_ts() {
        let ok = json!({ "type": "media", "streams": [
            { "id": "a", "kind": "camera", "label": "Kamera\u{7}", "muted": false },
            { "id": "b", "kind": "audio", "label": "", "muted": true },
        ]});
        let infos = parse_media(&ok).unwrap();
        assert_eq!(infos[0].label, "Kamera");
        assert_eq!(infos[1].label, "Freigabe");
        let seven = json!({ "streams": (0..7).map(|i| json!({ "id": i.to_string(), "kind": "camera", "label": "x", "muted": false })).collect::<Vec<_>>() });
        assert!(parse_media(&seven).is_none());
        assert!(parse_media(&json!({ "streams": [{ "id": "x".repeat(200), "kind": "camera", "label": "x", "muted": false }] })).is_none());
        assert!(parse_media(&json!({ "streams": [{ "id": "x", "kind": "microphone", "label": "x", "muted": false }] })).is_none());
        assert!(parse_media(&json!({ "streams": [{ "id": "x", "kind": "audio", "label": "x", "muted": "no" }] })).is_none());
    }

    #[test]
    fn ufrag_is_read_from_candidates() {
        assert_eq!(ufrag_of("candidate:1 1 udp 1 192.0.2.1 5000 typ host ufrag Xy1z network-id 1").as_deref(), Some("Xy1z"));
        assert_eq!(ufrag_of("candidate:1 1 udp 1 192.0.2.1 5000 typ host"), None);
    }
}

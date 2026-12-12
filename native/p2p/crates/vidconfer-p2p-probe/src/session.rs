//! Port of the guest parts of apps/web/src/conference.ts (relay socket, admission,
//! certificate, renewal, room state) and apps/web/src/media/mesh.ts (signed hello, ordered
//! signalling with sequence numbers, deterministic initial offerer, perfect negotiation,
//! the `vidconfer-control` data channel).
//!
//! One task owns all state. WebRTC callbacks only forward events into a channel, so every
//! signal is verified and applied strictly in arrival order, like the promise queues of
//! mesh.ts.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use libwebrtc::audio_stream::native::NativeAudioStream;
use libwebrtc::prelude::*;
use libwebrtc::stats::RtcStats;
use libwebrtc::video_stream::native::NativeVideoStream;
use serde_json::{json, Value};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use vidconfer_protocol as proto;
use vidconfer_protocol::{
    Admission, IceCandidateInit, Invite, PeerIdentity, Role, RoomState, SessionDescriptionInit,
    Signal, StreamInfo, StreamKind,
};

use crate::media::LocalMedia;

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
const CONTROL_LABEL: &str = "vidconfer-control";

pub struct Config {
    pub invite: Invite,
    pub origin: String,
    pub socket_url: String,
    pub identity: PeerIdentity,
    pub password: String,
    /// Stay this long after the first decoded remote video frame.
    pub duration: Duration,
    /// Give up if no remote video arrived by then.
    pub timeout: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Authenticating,
    Connecting,
    Connected,
    Disconnected,
    Failed,
}

/// Everything received from one remote track.
#[derive(Default)]
pub struct RemoteTrack {
    pub kind: String,
    pub stream_id: String,
    pub frames: AtomicU64,
    pub width: AtomicU64,
    pub height: AtomicU64,
    /// Number of distinct picture fingerprints among the frames (video) or the sum of
    /// absolute sample values in thousands (audio), to tell a moving picture/tone from a
    /// frozen/silent one.
    pub distinct: AtomicU64,
    pub first_frame_ms: AtomicU64,
}

#[derive(Default, serde::Serialize)]
pub struct Timeline {
    pub socket_open_ms: Option<u64>,
    pub admitted_ms: Option<u64>,
    pub hello_verified_ms: Option<u64>,
    pub peer_connected_ms: Option<u64>,
    pub data_channel_open_ms: Option<u64>,
    pub first_remote_video_ms: Option<u64>,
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
    status: Status,
    restart_attempts: u32,
    senders: Vec<RtpSender>,
    channel_open: bool,
}

enum Event {
    Ice { peer: String, generation: u64, candidate: IceCandidateInit },
    Negotiation { peer: String, generation: u64 },
    State { peer: String, generation: u64, state: PeerConnectionState },
    Channel { peer: String, generation: u64, channel: DataChannel },
    ChannelOpen { peer: String, generation: u64 },
    ChannelMessage { peer: String, generation: u64, text: String },
    Track { peer: String, generation: u64, track: MediaStreamTrack, streams: Vec<String> },
    RestartIce { peer: String, generation: u64 },
}

pub struct Outcome {
    pub reason: String,
    pub timeline: Timeline,
    pub remote: Vec<Arc<RemoteTrack>>,
    pub peers: Vec<Value>,
    pub stats: Value,
    pub errors: Vec<String>,
    pub call_started: Option<crate::metrics::Sample>,
}

pub struct Session {
    cfg: Config,
    factory: PeerConnectionFactory,
    media: Arc<LocalMedia>,
    tx: mpsc::UnboundedSender<Event>,
    rx: mpsc::UnboundedReceiver<Event>,
    sink: Option<SplitSink<Socket, Message>>,
    certificate: Option<String>,
    authenticated: bool,
    signal_online: bool,
    host_online: bool,
    pending_peers: Vec<(String, String)>,
    peers: HashMap<String, Peer>,
    departed: HashSet<String>,
    revoked: HashSet<String>,
    room_state: RoomState,
    ice_servers: Vec<IceServer>,
    next_generation: u64,
    remote: Arc<Mutex<Vec<Arc<RemoteTrack>>>>,
    started: Instant,
    timeline: Timeline,
    errors: Vec<String>,
    stop: Option<String>,
    reconnect_at: Option<Instant>,
    reconnect_attempts: u32,
}

macro_rules! log {
    ($self:ident, $($arg:tt)*) => {
        eprintln!("[{:>7.3}s] {}", $self.started.elapsed().as_secs_f64(), format!($($arg)*))
    };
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

fn status_text(status: Status) -> &'static str {
    match status {
        Status::Authenticating => "authenticating",
        Status::Connecting => "connecting",
        Status::Connected => "connected",
        Status::Disconnected => "disconnected",
        Status::Failed => "failed",
    }
}

impl Session {
    pub fn new(cfg: Config, factory: PeerConnectionFactory, media: Arc<LocalMedia>) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Session {
            cfg,
            factory,
            media,
            tx,
            rx,
            sink: None,
            certificate: None,
            authenticated: false,
            signal_online: false,
            host_online: false,
            pending_peers: Vec::new(),
            peers: HashMap::new(),
            departed: HashSet::new(),
            revoked: HashSet::new(),
            room_state: RoomState::default(),
            ice_servers: Vec::new(),
            next_generation: 0,
            remote: Arc::new(Mutex::new(Vec::new())),
            started: Instant::now(),
            timeline: Timeline::default(),
            errors: Vec::new(),
            stop: None,
            reconnect_at: None,
            reconnect_attempts: 0,
        }
    }

    fn elapsed_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    fn error(&mut self, text: impl Into<String>) {
        let text = text.into();
        log!(self, "error: {text}");
        if self.errors.len() < 50 {
            self.errors.push(text);
        }
    }

    // ---------------------------------------------------------------- relay socket

    async fn connect(&mut self) -> Result<SplitStream<Socket>, String> {
        let mut request =
            self.cfg.socket_url.as_str().into_client_request().map_err(|e| e.to_string())?;
        // The relay only accepts WebSockets from its configured origin (ALLOWED_ORIGIN).
        request.headers_mut().insert(
            "Origin",
            HeaderValue::from_str(&self.cfg.origin).map_err(|e| e.to_string())?,
        );
        let host = request.uri().host().unwrap_or_default().trim_matches(['[', ']']).to_owned();
        let port = request.uri().port_u16().unwrap_or(
            if request.uri().scheme_str() == Some("wss") { 443 } else { 80 },
        );
        let tcp = connect_tcp(&host, port).await.map_err(|e| e.to_string())?;
        let (socket, _) = tokio_tungstenite::client_async_tls(request, tcp)
            .await
            .map_err(|e| e.to_string())?;
        let (mut sink, stream) = socket.split();
        let resume = match &self.certificate {
            Some(_) => Some(
                proto::sign_renewal(&self.cfg.identity, &self.cfg.invite.room_id)
                    .map_err(|e| e.to_string())?,
            ),
            None => None,
        };
        let mut auth = json!({
            "type": "auth",
            "peer": self.cfg.identity.id,
            "session": self.cfg.identity.session,
            "accessToken": self.cfg.invite.access_token,
            "password": self.cfg.password,
        });
        if let (Some(certificate), Some(resume)) = (&self.certificate, resume) {
            auth["certificate"] = certificate.clone().into();
            auth["resume"] = resume.into();
        }
        sink.send(Message::Text(auth.to_string().into())).await.map_err(|e| e.to_string())?;
        self.sink = Some(sink);
        if self.timeline.socket_open_ms.is_none() {
            self.timeline.socket_open_ms = Some(self.elapsed_ms());
        }
        log!(self, "relay socket open, auth sent");
        Ok(stream)
    }

    async fn send(&mut self, message: Value) {
        if let Some(sink) = self.sink.as_mut() {
            if let Err(error) = sink.send(Message::Text(message.to_string().into())).await {
                self.error(format!("relay send failed: {error}"));
            }
        }
    }

    pub async fn run(mut self) -> Outcome {
        let deadline = tokio::time::sleep(self.cfg.timeout);
        tokio::pin!(deadline);
        let mut call_deadline: Option<Instant> = None;
        let mut call_started: Option<crate::metrics::Sample> = None;
        let mut admission_timer = tokio::time::interval(Duration::from_secs(5));
        let mut renewal_timer = tokio::time::interval(Duration::from_secs(90));
        let mut progress_timer = tokio::time::interval(Duration::from_secs(2));
        renewal_timer.tick().await;
        let mut stream = match self.connect().await {
            Ok(stream) => Some(stream),
            Err(error) => {
                self.error(format!("relay connection failed: {error}"));
                self.stop = Some("relay connection failed".into());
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
            let call_end = async {
                match call_deadline {
                    Some(at) => tokio::time::sleep_until(at.into()).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                message = next_message => match message {
                    Some(Ok(Message::Text(text))) => {
                        if text.len() <= 180_000 {
                            if let Err(error) = self.handle_server(text.as_str()).await {
                                self.error(format!("relay message rejected: {error}"));
                            }
                        }
                    }
                    Some(Ok(Message::Close(frame))) => {
                        let code = frame.as_ref().map(|f| u16::from(f.code)).unwrap_or(1005);
                        stream = None;
                        self.socket_closed(code);
                    }
                    Some(Ok(_)) => {}
                    Some(Err(error)) => {
                        self.error(format!("relay socket error: {error}"));
                        stream = None;
                        self.socket_closed(1006);
                    }
                    None => {
                        stream = None;
                        self.socket_closed(1006);
                    }
                },
                Some(event) = self.rx.recv() => self.handle_event(event).await,
                _ = admission_timer.tick() => {
                    if !self.authenticated && self.signal_online {
                        self.request_admission().await;
                    }
                }
                _ = renewal_timer.tick() => self.renew().await,
                _ = progress_timer.tick() => {
                    self.progress().await;
                    if call_deadline.is_none() && self.timeline.first_remote_video_ms.is_some() {
                        let start = Instant::now();
                        call_started = Some(crate::metrics::sample());
                        call_deadline = Some(start + self.cfg.duration);
                        log!(self, "remote video is flowing; staying {}s in the call", self.cfg.duration.as_secs());
                    }
                }
                _ = reconnect => {
                    self.reconnect_at = None;
                    match self.connect().await {
                        Ok(s) => stream = Some(s),
                        Err(error) => {
                            self.error(format!("reconnect failed: {error}"));
                            self.schedule_reconnect();
                        }
                    }
                }
                _ = call_end => self.stop = Some("finished".into()),
                _ = &mut deadline, if call_deadline.is_none() => {
                    self.stop = Some("timeout before remote video arrived".into());
                }
            }
        }
        let reason = self.stop.clone().unwrap_or_default();
        log!(self, "leaving: {reason}");
        let stats = self.collect_stats().await;
        self.leave().await;
        let peers = self
            .peers
            .iter()
            .map(|(id, p)| {
                json!({
                    "id": id, "name": p.admission.name, "role": p.admission.role.as_str(),
                    "status": status_text(p.status), "streams": p.infos,
                })
            })
            .collect();
        let remote = self.remote.lock().unwrap().clone();
        Outcome {
            reason,
            timeline: std::mem::take(&mut self.timeline),
            remote,
            peers,
            stats,
            errors: std::mem::take(&mut self.errors),
            call_started,
        }
    }

    fn socket_closed(&mut self, code: u16) {
        self.signal_online = false;
        self.sink = None;
        log!(self, "relay socket closed ({code})");
        if code == 1008 {
            // Final rejection: wrong link or password, or removed.
            if self.certificate.is_none() {
                self.stop = Some("access rejected by the relay (1008)".into());
            }
            return;
        }
        if code == 1000 {
            self.stop = Some("relay closed the room".into());
            return;
        }
        self.schedule_reconnect();
    }

    fn schedule_reconnect(&mut self) {
        let delay = Duration::from_millis((1000u64 << self.reconnect_attempts.min(4)).min(15_000));
        self.reconnect_attempts += 1;
        self.reconnect_at = Some(Instant::now() + delay);
    }

    async fn handle_server(&mut self, text: &str) -> Result<(), String> {
        let message: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let field = |name: &str| message.get(name).and_then(Value::as_str).unwrap_or_default();
        match field("type") {
            "hello" => {
                self.signal_online = true;
                self.reconnect_attempts = 0;
                self.host_online = message.get("hostPeer").is_some_and(|h| !h.is_null());
                for peer in message["peers"].as_array().into_iter().flatten() {
                    if let (Some(id), Some(certificate)) =
                        (peer["id"].as_str(), peer["certificate"].as_str())
                    {
                        self.pending_peers.push((id.to_owned(), certificate.to_owned()));
                    }
                }
                // mesh.ts refuses media relays: only STUN URLs are acceptable.
                let mut servers = Vec::new();
                for server in message["iceServers"].as_array().into_iter().flatten() {
                    let urls: Vec<String> = match &server["urls"] {
                        Value::String(u) => vec![u.clone()],
                        Value::Array(list) => {
                            list.iter().filter_map(|u| u.as_str().map(str::to_owned)).collect()
                        }
                        _ => vec![],
                    };
                    if urls.iter().any(|u| !(u.starts_with("stun:") || u.starts_with("stuns:"))) {
                        self.stop = Some("relay offered a media relay (TURN), refused".into());
                        return Err("Medienrelays sind nicht zugelassen.".into());
                    }
                    servers.push(IceServer { urls, username: String::new(), password: String::new() });
                }
                self.ice_servers = servers;
                log!(self, "relay hello: {} admitted peer(s), host online: {}", self.pending_peers.len(), self.host_online);
                match self.certificate.clone() {
                    Some(certificate) => {
                        if proto::verify_admission(&certificate, &self.cfg.invite.host_public, &self.cfg.invite.room_id).is_ok() {
                            self.install_certificate(&certificate).await?;
                        } else {
                            self.request_admission().await;
                        }
                    }
                    None => self.request_admission().await,
                }
            }
            "certificate" => self.install_certificate(field("certificate")).await?,
            "peer" => {
                self.pending_peers.push((field("id").to_owned(), field("certificate").to_owned()));
                if self.authenticated {
                    self.add_pending_peers().await;
                }
            }
            "signal" => {
                if self.authenticated {
                    let (from, certificate, token) =
                        (field("from").to_owned(), field("certificate").to_owned(), field("token").to_owned());
                    self.receive(&from, &certificate, &token).await;
                }
            }
            "host-available" => {
                self.host_online = true;
                if !self.authenticated {
                    self.request_admission().await;
                } else {
                    self.renew().await;
                }
            }
            "left" => {
                let id = field("id").to_owned();
                self.pending_peers.retain(|(p, _)| *p != id);
                let keep = self
                    .peers
                    .get(&id)
                    .is_some_and(|p| matches!(p.status, Status::Connected | Status::Connecting));
                if !keep {
                    self.remove_peer(&id);
                }
            }
            "admin" => self.accept_admin(field("token"), None).await?,
            "ended" => self.stop = Some("the conference has expired".into()),
            "error" => {
                let code = field("code");
                log!(self, "relay error: {code}");
                match code {
                    "expired" => self.stop = Some("conference ended or expired".into()),
                    "removed" => self.stop = Some("the host removed this participant".into()),
                    _ => self.error(format!("relay error {code}: {}", field("message"))),
                }
            }
            _ => {}
        }
        Ok(())
    }

    async fn request_admission(&mut self) {
        if let Some(_certificate) = &self.certificate {
            match proto::sign_renewal(&self.cfg.identity, &self.cfg.invite.room_id) {
                Ok(token) => self.send(json!({ "type": "renew", "token": token })).await,
                Err(e) => self.error(format!("renewal signing failed: {e}")),
            }
            if self.room_state.locked {
                return;
            }
        }
        match proto::invitation_proof(&self.cfg.invite, &self.cfg.identity) {
            Ok(proof) => {
                log!(self, "requesting admission (host online: {})", self.host_online);
                self.send(json!({ "type": "admit", "proof": proof })).await;
            }
            Err(e) => self.error(format!("invitation proof failed: {e}")),
        }
    }

    async fn renew(&mut self) {
        if !self.signal_online || !self.authenticated {
            return;
        }
        if let Ok(token) = proto::sign_renewal(&self.cfg.identity, &self.cfg.invite.room_id) {
            self.send(json!({ "type": "renew", "token": token })).await;
        }
    }

    async fn install_certificate(&mut self, certificate: &str) -> Result<(), String> {
        let admission = proto::verify_admission(
            certificate,
            &self.cfg.invite.host_public,
            &self.cfg.invite.room_id,
        )
        .map_err(|e| e.to_string())?;
        let me = &self.cfg.identity;
        if admission.peer != me.id
            || admission.session != me.session
            || !admission.key.same_key(&me.public_key)
            || admission.role != Role::Guest
        {
            return Err("Der ZugangsschlÃ¼ssel passt nicht zu diesem GerÃ¤t.".into());
        }
        self.apply_state(&admission.state)?;
        if self.stop.is_some() {
            return Ok(());
        }
        let first = self.certificate.is_none();
        self.certificate = Some(certificate.to_owned());
        self.authenticated = true;
        if first {
            self.timeline.admitted_ms = Some(self.elapsed_ms());
            log!(self, "admitted by the host as \"{}\" (certificate valid {} s)", admission.name, admission.exp - admission.iat);
        }
        self.send(json!({ "type": "ready", "certificate": certificate })).await;
        self.add_pending_peers().await;
        Ok(())
    }

    async fn add_pending_peers(&mut self) {
        for (id, certificate) in std::mem::take(&mut self.pending_peers) {
            if self.room_state.revoked.contains(&id) {
                continue;
            }
            if let Err(e) = self.register(&certificate).await {
                self.error(format!("participant rejected: {e}"));
            }
        }
    }

    fn validate_state(&self, state: &RoomState) -> Result<bool, String> {
        if state.version < self.room_state.version {
            return Ok(false);
        }
        let current = &self.room_state;
        if current.revoked.iter().any(|id| !state.revoked.contains(id))
            || (state.version == current.version
                && (state.revoked.len() != current.revoked.len()
                    || state.locked != current.locked
                    || state.ended != current.ended))
        {
            return Err("WidersprÃ¼chlicher Konferenzzustand.".into());
        }
        Ok(true)
    }

    fn apply_state(&mut self, state: &RoomState) -> Result<(), String> {
        if !self.validate_state(state)? {
            return Ok(());
        }
        self.room_state = state.clone();
        self.revoked = state.revoked.iter().cloned().collect();
        for id in state.revoked.clone() {
            self.remove_peer(&id);
        }
        if state.ended {
            self.stop = Some("the host ended the conference".into());
        } else if state.revoked.contains(&self.cfg.identity.id) {
            self.stop = Some("the host removed this participant".into());
        }
        Ok(())
    }

    async fn accept_admin(&mut self, token: &str, secret: Option<&str>) -> Result<(), String> {
        let command = proto::verify_admin(token, &self.cfg.invite.host_public, &self.cfg.invite.room_id)
            .map_err(|e| e.to_string())?;
        if !self.validate_state(&command.state)? {
            return Ok(());
        }
        let fresh = command.state.version > self.room_state.version;
        if let Some(access_token) = &command.access_token {
            self.cfg.invite.access_token = access_token.clone();
            if let (Some(secret), Some(hash)) = (secret, &command.secret_hash) {
                if proto::js::is_token(secret) && proto::secret_hash(secret) == *hash {
                    self.cfg.invite.secret = secret.to_owned();
                }
            }
        }
        log!(self, "host command: {:?} (version {})", command.action, command.state.version);
        self.apply_state(&command.state)?;
        if fresh && self.stop.is_none() {
            let message = json!({ "type": "admin", "token": token, "secret": secret }).to_string();
            for (id, peer) in &self.peers {
                if Some(id) != command.target.as_ref() && !self.revoked.contains(id) {
                    if let Some(channel) = &peer.channel {
                        let _ = channel.send(message.as_bytes(), false);
                    }
                }
            }
        }
        Ok(())
    }

    // ---------------------------------------------------------------- mesh

    async fn register(&mut self, certificate: &str) -> Result<Option<String>, String> {
        let admission = proto::verify_admission(
            certificate,
            &self.cfg.invite.host_public,
            &self.cfg.invite.room_id,
        )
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
        log!(self, "participant {} ({}) admitted by the host", admission.name, admission.role.as_str());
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
                status: Status::Authenticating,
                restart_attempts: 0,
                senders: Vec::new(),
                channel_open: false,
            },
        );
        self.send_signal(&id, Signal { hello: Some(true), ..Default::default() }).await;
        Ok(Some(id))
    }

    async fn send_signal(&mut self, id: &str, mut signal: Signal) {
        let Some(peer) = self.peers.get_mut(id) else { return };
        peer.out_sequence += 1;
        signal.room = self.cfg.invite.room_id.clone();
        signal.from = self.cfg.identity.id.clone();
        signal.to = peer.admission.peer.clone();
        signal.from_session = self.cfg.identity.session.clone();
        signal.to_session = peer.admission.session.clone();
        signal.sequence = peer.out_sequence;
        match proto::sign_signal(&self.cfg.identity, &signal) {
            Ok(token) => self.send(json!({ "type": "signal", "to": id, "token": token })).await,
            Err(e) => self.error(format!("signal could not be signed: {e}")),
        }
    }

    async fn receive(&mut self, from: &str, certificate: &str, token: &str) {
        if !self.peers.contains_key(from) {
            match self.register(certificate).await {
                Ok(Some(id)) if id == from => {}
                Ok(_) => return,
                Err(e) => {
                    self.error(format!("unauthenticated participant rejected: {e}"));
                    return;
                }
            }
        }
        if self.revoked.contains(from) {
            return;
        }
        let peer = self.peers.get(from).expect("registered");
        let verified = proto::verify_signal(
            token,
            &peer.admission,
            &self.cfg.identity.id,
            &self.cfg.identity.session,
            &self.cfg.invite.room_id,
        );
        let message = match verified {
            Ok(v) if v.signal.sequence > peer.in_sequence => v.signal,
            Ok(_) => return self.error("replayed signal rejected"),
            Err(e) => return self.error(format!("unauthenticated signal rejected: {e}")),
        };
        let now = proto::now_s();
        let peer = self.peers.get_mut(from).expect("registered");
        peer.in_sequence = message.sequence;
        if message.hello == Some(true) {
            if (peer.pc.is_none() || message.reset == Some(true)) && peer.admission.exp <= now {
                return self.error("participant certificate must be renewed first");
            }
            if message.reset == Some(true) {
                self.close_connection(from);
            }
            let peer = self.peers.get_mut(from).expect("registered");
            if !peer.authenticated {
                peer.authenticated = true;
                let name = peer.admission.name.clone();
                if self.timeline.hello_verified_ms.is_none() {
                    self.timeline.hello_verified_ms = Some(self.elapsed_ms());
                }
                log!(self, "signed hello verified: {name} holds its session key");
                self.send_signal(from, Signal { hello: Some(true), ..Default::default() }).await;
                if let Err(e) = self.create_connection(from) {
                    self.error(format!("peer connection failed: {e}"));
                }
            }
            return;
        }
        if !peer.authenticated || peer.pc.is_none() {
            return self.error("peer has not proven key possession");
        }
        let result = if let Some(description) = message.description {
            self.apply_description(from, description, message.streams.unwrap_or_default()).await
        } else if let Some(candidate) = message.candidate {
            let peer = self.peers.get_mut(from).expect("registered");
            if peer.remote_sdp.is_none() {
                if peer.candidates.len() < 64 {
                    peer.candidates.push(candidate);
                }
                Ok(())
            } else {
                self.add_candidate(from, candidate).await;
                Ok(())
            }
        } else {
            Ok(())
        };
        if let Err(e) = result {
            if let Some(peer) = self.peers.get_mut(from) {
                peer.status = Status::Failed;
            }
            self.error(format!("direct connection could not be established: {e}"));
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
        let ready_for_offer =
            !peer.making_offer && (pc.signaling_state() == SignalingState::Stable || peer.setting_answer);
        let collision = is_offer && !ready_for_offer;
        // The participant with the lower id is "impolite" and ignores colliding offers.
        peer.ignore_offer = my_id.as_str() < peer.admission.peer.as_str() && collision;
        if peer.ignore_offer {
            log!(self, "ignoring colliding offer (impolite side)");
            return Ok(());
        }
        let kind = if is_offer { SdpType::Offer } else { SdpType::Answer };
        if collision {
            // Polite side: roll back our own offer before accepting theirs.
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
        log!(self, "remote {} applied (streams: {})", description.kind,
            peer.infos.iter().map(|s| format!("{:?}{}", s.kind, if s.muted { " muted" } else { "" })).collect::<Vec<_>>().join(", "));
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
            log!(self, "answer sent");
        }
        Ok(())
    }

    async fn add_candidate(&mut self, id: &str, candidate: IceCandidateInit) {
        let Some(peer) = self.peers.get(id) else { return };
        let (Some(pc), Some(sdp)) = (peer.pc.clone(), peer.remote_sdp.as_ref()) else { return };
        // Signed candidates from an earlier ICE generation must not poison the session.
        let ufrag = candidate.username_fragment.clone().or_else(|| {
            let mut words = candidate.candidate.split_whitespace();
            words.by_ref().find(|w| *w == "ufrag").and_then(|_| words.next().map(str::to_owned))
        });
        let current: Vec<&str> =
            sdp.lines().filter_map(|l| l.trim_end().strip_prefix("a=ice-ufrag:")).collect();
        if let Some(ufrag) = &ufrag {
            if !current.contains(&ufrag.as_str()) {
                return;
            }
        }
        let parsed = IceCandidate::parse(
            candidate.sdp_mid.as_deref().unwrap_or("0"),
            candidate.sdp_mline_index.unwrap_or(0) as i32,
            &candidate.candidate,
        );
        match parsed {
            Ok(c) => {
                if let Err(e) = pc.add_ice_candidate(c).await {
                    let ignore = peer.ignore_offer;
                    if !ignore {
                        self.error(format!("stale ICE candidate dropped: {e}"));
                    }
                }
            }
            Err(e) => self.error(format!("ICE candidate unparsable: {e}")),
        }
    }

    fn create_connection(&mut self, id: &str) -> Result<(), String> {
        let my_id = self.cfg.identity.id.clone();
        self.next_generation += 1;
        let generation = self.next_generation;
        let now = proto::now_s();
        let peer = self.peers.get_mut(id).expect("registered");
        if !peer.authenticated || self.revoked.contains(id) || peer.admission.exp <= now {
            return Err("unauthenticated participant or expired certificate".into());
        }
        if peer.pc.is_some() {
            return Ok(());
        }
        let mut config = RtcConfiguration::default();
        config.ice_servers = self.ice_servers.clone();
        config.continual_gathering_policy = ContinualGatheringPolicy::GatherOnce;
        let pc = self.factory.create_peer_connection(config).map_err(|e| e.to_string())?;
        let peer_id = id.to_owned();
        let tx = self.tx.clone();
        let p = peer_id.clone();
        pc.on_ice_candidate(Some(Box::new(move |candidate: IceCandidate| {
            let text = candidate.candidate();
            let ufrag = {
                let mut words = text.split_whitespace();
                words.by_ref().find(|w| *w == "ufrag").and_then(|_| words.next().map(str::to_owned))
            };
            let _ = tx.send(Event::Ice {
                peer: p.clone(),
                generation,
                candidate: IceCandidateInit {
                    candidate: text,
                    sdp_mid: Some(candidate.sdp_mid()),
                    sdp_mline_index: Some(candidate.sdp_mline_index().max(0) as u32),
                    username_fragment: ufrag,
                },
            });
        })));
        let (tx, p) = (self.tx.clone(), peer_id.clone());
        pc.on_negotiation_needed(Some(Box::new(move |_| {
            let _ = tx.send(Event::Negotiation { peer: p.clone(), generation });
        })));
        let (tx, p) = (self.tx.clone(), peer_id.clone());
        pc.on_connection_state_change(Some(Box::new(move |state| {
            let _ = tx.send(Event::State { peer: p.clone(), generation, state });
        })));
        let (tx, p) = (self.tx.clone(), peer_id.clone());
        pc.on_data_channel(Some(Box::new(move |channel| {
            let _ = tx.send(Event::Channel { peer: p.clone(), generation, channel });
        })));
        let (tx, p) = (self.tx.clone(), peer_id.clone());
        pc.on_track(Some(Box::new(move |event| {
            let streams = event.streams.iter().map(|s| s.id()).collect();
            let _ = tx.send(Event::Track { peer: p.clone(), generation, track: event.track, streams });
        })));
        peer.pc = Some(pc.clone());
        peer.generation = generation;
        peer.status = Status::Connecting;
        if my_id.as_str() < id {
            let channel = pc
                .create_data_channel(CONTROL_LABEL, DataChannelInit { ordered: true, ..Default::default() })
                .map_err(|e| e.to_string())?;
            self.setup_channel(id, generation, channel);
        }
        // syncPeer: attach the local tracks with their MediaStream ids.
        let mut senders = Vec::new();
        for (track, stream) in self.media.tracks() {
            senders.push(pc.add_track(track, &[stream]).map_err(|e| e.to_string())?);
        }
        let peer = self.peers.get_mut(id).expect("registered");
        peer.senders = senders;
        log!(self, "peer connection created ({} initial offer)", if my_id.as_str() < id { "this client makes the" } else { "the browser makes the" });
        self.apply_quality(id);
        Ok(())
    }

    /// mesh.ts `quality()`: camera budget and frame rate, small audio budget.
    fn apply_quality(&mut self, id: &str) {
        let Some(peer) = self.peers.get(id) else { return };
        for sender in &peer.senders {
            let mut parameters = sender.parameters();
            if parameters.encodings.is_empty() {
                continue;
            }
            let video = matches!(sender.track(), Some(MediaStreamTrack::Video(_)));
            for encoding in parameters.encodings.iter_mut() {
                if video {
                    encoding.max_bitrate = Some(300_000);
                    encoding.max_framerate = Some(8.0);
                    encoding.scale_resolution_down_by = Some(1.0);
                } else {
                    encoding.max_bitrate = Some(40_000);
                }
            }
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
            if state == DataChannelState::Open {
                let _ = tx.send(Event::ChannelOpen { peer: p.clone(), generation });
            }
        })));
        let (tx, p) = (self.tx.clone(), id.to_owned());
        channel.on_message(Some(Box::new(move |buffer: DataBuffer| {
            if !buffer.binary && buffer.data.len() <= 100_000 {
                let text = String::from_utf8_lossy(buffer.data).into_owned();
                let _ = tx.send(Event::ChannelMessage { peer: p.clone(), generation, text });
            }
        })));
        let open = channel.state() == DataChannelState::Open;
        if let Some(peer) = self.peers.get_mut(id) {
            peer.channel = Some(channel);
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
        let (id, generation) = match &event {
            Event::Ice { peer, generation, .. }
            | Event::Negotiation { peer, generation }
            | Event::State { peer, generation, .. }
            | Event::Channel { peer, generation, .. }
            | Event::ChannelOpen { peer, generation }
            | Event::ChannelMessage { peer, generation, .. }
            | Event::Track { peer, generation, .. }
            | Event::RestartIce { peer, generation } => (peer.clone(), *generation),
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
                if let Err(e) = self.negotiate(&id).await {
                    self.error(format!("renegotiation failed: {e}"));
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
                if self.timeline.data_channel_open_ms.is_none() {
                    self.timeline.data_channel_open_ms = Some(self.elapsed_ms());
                }
                log!(self, "control channel open; announcing media");
                self.send_media_state(&id);
            }
            Event::ChannelMessage { text, .. } => self.control_message(&id, &text).await,
            Event::Track { track, streams, .. } => self.remote_track(&id, track, streams),
            Event::RestartIce { .. } => {
                if let Some(pc) = self.peers.get(&id).and_then(|p| p.pc.clone()) {
                    if pc.connection_state() == PeerConnectionState::Failed {
                        log!(self, "restarting ICE");
                        pc.restart_ice();
                    }
                }
            }
        }
    }

    async fn negotiate(&mut self, id: &str) -> Result<(), String> {
        let my_id = self.cfg.identity.id.clone();
        let peer = self.peers.get_mut(id).expect("registered");
        let pc = peer.pc.clone().expect("connection");
        if pc.signaling_state() != SignalingState::Stable
            || pc.connection_state() == PeerConnectionState::Closed
        {
            return Ok(());
        }
        // Deterministic initial offerer: avoids rolling back freshly added transceivers.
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
        log!(self, "offer sent");
        Ok(())
    }

    fn connection_state(&mut self, id: &str, generation: u64, state: PeerConnectionState) {
        let elapsed = self.elapsed_ms();
        let Some(peer) = self.peers.get_mut(id) else { return };
        peer.status = match state {
            PeerConnectionState::Connected => Status::Connected,
            PeerConnectionState::Failed => Status::Failed,
            PeerConnectionState::Disconnected => Status::Disconnected,
            _ => Status::Connecting,
        };
        let name = peer.admission.name.clone();
        if state == PeerConnectionState::Connected {
            peer.restart_attempts = 0;
            if self.timeline.peer_connected_ms.is_none() {
                self.timeline.peer_connected_ms = Some(elapsed);
            }
        }
        if state == PeerConnectionState::Failed && peer.restart_attempts < 2 {
            peer.restart_attempts += 1;
            let (tx, p, delay) = (self.tx.clone(), id.to_owned(), 1500 * peer.restart_attempts as u64);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(delay)).await;
                let _ = tx.send(Event::RestartIce { peer: p, generation });
            });
        }
        log!(self, "connection to {name}: {state:?}");
        if state == PeerConnectionState::Connected {
            self.apply_quality(id);
        }
    }

    async fn control_message(&mut self, id: &str, text: &str) {
        let Ok(m) = serde_json::from_str::<Value>(text) else { return };
        match m["type"].as_str() {
            Some("media") => {
                let Some(streams) = m["streams"].as_array().filter(|s| s.len() <= 6) else { return };
                let mut infos = Vec::new();
                for s in streams {
                    let Ok(mut info) = serde_json::from_value::<StreamInfo>(s.clone()) else { return };
                    if proto::js::utf16_len(&info.id) >= 200 {
                        return;
                    }
                    info.label = proto::clean_name(&info.label, "Freigabe");
                    infos.push(info);
                }
                if let Some(peer) = self.peers.get_mut(id) {
                    peer.infos = infos;
                    let text = peer
                        .infos
                        .iter()
                        .map(|s| format!("{:?}{}", s.kind, if s.muted { " muted" } else { "" }))
                        .collect::<Vec<_>>()
                        .join(", ");
                    log!(self, "media of {}: {}", peer.admission.name, text);
                }
            }
            Some("admin") => {
                if let Some(token) = m["token"].as_str() {
                    let token = token.to_owned();
                    let secret = m["secret"].as_str().map(str::to_owned);
                    if let Err(e) = self.accept_admin(&token, secret.as_deref()).await {
                        self.error(format!("invalid host command rejected: {e}"));
                    }
                }
            }
            Some("leave") => {
                if let Some(peer) = self.peers.get(id) {
                    self.departed.insert(format!("{}:{}", peer.admission.peer, peer.admission.session));
                }
                log!(self, "participant left");
                self.remove_peer(id);
            }
            _ => {}
        }
    }

    fn remote_track(&mut self, id: &str, track: MediaStreamTrack, streams: Vec<String>) {
        let stream_id = streams.first().cloned().unwrap_or_default();
        let kind = self
            .peers
            .get(id)
            .and_then(|p| p.infos.iter().find(|i| i.id == stream_id))
            .map(|i| match i.kind {
                StreamKind::Camera => "camera",
                StreamKind::Audio => "audio",
                StreamKind::Screen => "screen",
            })
            .unwrap_or(match track {
                MediaStreamTrack::Audio(_) => "audio",
                MediaStreamTrack::Video(_) => "camera",
            });
        log!(self, "remote track: {kind}");
        let remote = Arc::new(RemoteTrack { kind: kind.to_owned(), stream_id, ..Default::default() });
        self.remote.lock().unwrap().push(remote.clone());
        let started = self.started;
        match track {
            MediaStreamTrack::Video(video) => {
                let tx = self.tx.clone();
                tokio::spawn(async move {
                    let mut frames = NativeVideoStream::new(video);
                    let mut seen = HashSet::new();
                    while let Some(frame) = frames.next().await {
                        let n = remote.frames.fetch_add(1, Ordering::Relaxed);
                        if n == 0 {
                            remote.first_frame_ms.store(started.elapsed().as_millis() as u64, Ordering::Relaxed);
                        }
                        remote.width.store(frame.buffer.width() as u64, Ordering::Relaxed);
                        remote.height.store(frame.buffer.height() as u64, Ordering::Relaxed);
                        // A fingerprint of the whole luma plane tells moving from frozen video.
                        if seen.len() < 10_000 {
                            let i420 = frame.buffer.to_i420();
                            let (y, _, _) = i420.data();
                            let fingerprint: u64 = y.iter().fold(1469598103934665603u64, |h, &b| (h ^ b as u64).wrapping_mul(1099511628211));
                            if seen.insert(fingerprint) {
                                remote.distinct.store(seen.len() as u64, Ordering::Relaxed);
                            }
                        }
                    }
                    drop(tx);
                });
            }
            MediaStreamTrack::Audio(audio) => {
                tokio::spawn(async move {
                    let mut frames = NativeAudioStream::new(audio, crate::media::SAMPLE_RATE as i32, 1);
                    while let Some(frame) = frames.next().await {
                        let n = remote.frames.fetch_add(1, Ordering::Relaxed);
                        if n == 0 {
                            remote.first_frame_ms.store(started.elapsed().as_millis() as u64, Ordering::Relaxed);
                        }
                        let energy: u64 = frame.data.iter().map(|s| s.unsigned_abs() as u64).sum();
                        remote.distinct.fetch_add(energy / 1000, Ordering::Relaxed);
                    }
                });
            }
        }
    }

    fn close_connection(&mut self, id: &str) {
        let Some(peer) = self.peers.get_mut(id) else { return };
        if let Some(channel) = peer.channel.take() {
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
        peer.senders.clear();
        peer.channel_open = false;
        peer.authenticated = false;
        peer.candidates.clear();
        peer.remote_sdp = None;
    }

    fn remove_peer(&mut self, id: &str) {
        self.close_connection(id);
        self.peers.remove(id);
    }

    async fn progress(&mut self) {
        let remote = self.remote.lock().unwrap().clone();
        let video = remote.iter().filter(|r| r.kind != "audio").map(|r| r.frames.load(Ordering::Relaxed)).sum::<u64>();
        let audio = remote.iter().filter(|r| r.kind == "audio").map(|r| r.frames.load(Ordering::Relaxed)).sum::<u64>();
        if video > 0 && self.timeline.first_remote_video_ms.is_none() {
            self.timeline.first_remote_video_ms = remote
                .iter()
                .filter(|r| r.kind != "audio" && r.frames.load(Ordering::Relaxed) > 0)
                .map(|r| r.first_frame_ms.load(Ordering::Relaxed))
                .min();
        }
        let states: Vec<String> = self.peers.values().map(|p| format!("{}={}", p.admission.name, status_text(p.status))).collect();
        log!(self, "peers [{}], received video frames {video}, audio frames {audio}, sent video frames {}",
            states.join(", "), self.media.counters.video_frames.load(Ordering::Relaxed));
    }

    async fn collect_stats(&mut self) -> Value {
        let mut out = Vec::new();
        for (id, peer) in &self.peers {
            let Some(pc) = &peer.pc else { continue };
            let Ok(stats) = pc.get_stats().await else { continue };
            let codecs: HashMap<String, String> = stats
                .iter()
                .filter_map(|s| match s {
                    RtcStats::Codec(c) => Some((c.rtc.id.clone(), c.codec.mime_type.clone())),
                    _ => None,
                })
                .collect();
            for s in &stats {
                match s {
                    RtcStats::InboundRtp(r) => out.push(json!({
                        "peer": id, "direction": "inbound", "kind": r.stream.kind,
                        "codec": codecs.get(&r.stream.codec_id),
                        "framesDecoded": r.inbound.frames_decoded,
                        "frameWidth": r.inbound.frame_width, "frameHeight": r.inbound.frame_height,
                        "bytesReceived": r.inbound.bytes_received,
                        "packetsLost": r.received.packets_lost,
                    })),
                    RtcStats::OutboundRtp(r) => out.push(json!({
                        "peer": id, "direction": "outbound", "kind": r.stream.kind,
                        "codec": codecs.get(&r.stream.codec_id),
                        "framesEncoded": r.outbound.frames_encoded,
                        "frameWidth": r.outbound.frame_width, "frameHeight": r.outbound.frame_height,
                        "bytesSent": r.sent.bytes_sent,
                    })),
                    _ => {}
                }
            }
        }
        Value::Array(out)
    }

    async fn leave(&mut self) {
        // conference.ts announces the departure on every open control channel.
        let mut announced = false;
        for peer in self.peers.values() {
            if let Some(channel) = &peer.channel {
                if channel.state() == DataChannelState::Open {
                    announced |= channel.send(br#"{"type":"leave"}"#, false).is_ok();
                }
            }
        }
        if announced {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let ids: Vec<String> = self.peers.keys().cloned().collect();
        for id in ids {
            self.close_connection(&id);
        }
        if let Some(mut sink) = self.sink.take() {
            let _ = sink.send(Message::Close(None)).await;
        }
    }
}

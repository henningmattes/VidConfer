//! Loopback control listener, the only TCP listener of the SFU. Plain HTTP/1.1, one thread
//! per connection:
//!
//! - `GET /health`: `ok`, no authentication.
//! - `GET /control`: WebSocket for the Node app. `Authorization: Bearer <secret>` required, any
//!   request with an `Origin` (or `Sec-Fetch-Site`) header is refused, so browsers cannot talk
//!   to it even through DNS rebinding. Exactly one control connection is active; a newly
//!   authenticated one replaces the old one, and every session ends with the connection that
//!   created it.
//! - `GET /debug/stats` (`--debug`) and `GET /debug/inspect` (`--inspect`), same bearer.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use str0m::change::SdpAnswer;
use tungstenite::protocol::{Role, WebSocketConfig};
use tungstenite::{Message, WebSocket};

use crate::config::Config;
use crate::control::{self, Auth, MsgError, NodeMsg};
use crate::sfu::{self, Command, NodeCommand, Shared};

const MAX_CONNECTIONS: usize = 16;
const MAX_HEADER: usize = 16 * 1024;
/// Hard WebSocket frame/message limit. Messages between `control::MAX_MESSAGE` and this are
/// refused individually without dropping the connection.
pub const MAX_WS_FRAME: usize = 1024 * 1024;
/// How long the control thread waits for input before it forwards queued events.
const POLL: Duration = Duration::from_millis(5);
/// More garbage messages than this within `GARBAGE_WINDOW` close the control connection.
const GARBAGE_LIMIT: u32 = 50;
const GARBAGE_WINDOW: Duration = Duration::from_secs(10);

struct Ctx {
    config: Config,
    cmd_tx: Mutex<Sender<Command>>,
    shared: Arc<Shared>,
    connections: AtomicUsize,
    next_conn: AtomicU64,
}

pub fn serve(listener: TcpListener, config: Config, cmd_tx: Sender<Command>, shared: Arc<Shared>) {
    let ctx = Arc::new(Ctx {
        config,
        cmd_tx: Mutex::new(cmd_tx),
        shared,
        connections: AtomicUsize::new(0),
        next_conn: AtomicU64::new(1),
    });
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        if ctx.connections.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            ctx.connections.fetch_sub(1, Ordering::SeqCst);
            continue;
        }
        let ctx = ctx.clone();
        thread::spawn(move || {
            if let Err(e) = handle_connection(stream, &ctx) {
                debug!("connection ended: {e}");
            }
            ctx.connections.fetch_sub(1, Ordering::SeqCst);
        });
    }
}

struct Request {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

fn read_request(stream: &mut TcpStream) -> std::io::Result<Option<Request>> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    let end = loop {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            return Ok(None);
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if buf.len() > MAX_HEADER {
            return Ok(None);
        }
    };
    // GET requests only: no body is expected after the header. A WebSocket client may send
    // its first frame right behind the handshake only after the 101, so nothing is lost.
    let head = String::from_utf8_lossy(&buf[..end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let method = first.next().unwrap_or_default().to_string();
    let path = first.next().unwrap_or_default().to_string();
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect();
    Ok(Some(Request {
        method,
        path,
        headers,
    }))
}

fn respond(stream: &mut TcpStream, status: &str, ctype: &str, body: &[u8]) -> std::io::Result<()> {
    let extra = if status.starts_with("401") {
        "WWW-Authenticate: Bearer\r\n"
    } else {
        ""
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n{extra}\
         Connection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

fn handle_connection(mut stream: TcpStream, ctx: &Ctx) -> std::io::Result<()> {
    let Some(req) = read_request(&mut stream)? else {
        return Ok(());
    };
    if req.method != "GET" {
        return respond(
            &mut stream,
            "405 Method Not Allowed",
            "text/plain",
            b"GET only",
        );
    }
    let path = req.path.split('?').next().unwrap_or("/").to_string();
    let protected = match path.as_str() {
        "/health" => return respond(&mut stream, "200 OK", "text/plain", b"ok"),
        "/control" => true,
        "/debug/stats" => ctx.config.debug,
        "/debug/inspect" => ctx.config.inspect,
        _ => false,
    };
    if !protected {
        return respond(&mut stream, "404 Not Found", "text/plain", b"not found");
    }
    // Browsers always send Origin on WebSocket and cross-origin requests; Node's ws client
    // sends none.
    if req.header("Origin").is_some() || req.header("Sec-Fetch-Site").is_some() {
        return respond(&mut stream, "403 Forbidden", "text/plain", b"forbidden");
    }
    match control::check_bearer(req.header("Authorization"), ctx.config.secret.expose()) {
        Auth::Ok => {}
        Auth::Missing => {
            return respond(
                &mut stream,
                "401 Unauthorized",
                "text/plain",
                b"unauthorized",
            );
        }
        Auth::Wrong => {
            warn!("control request with a wrong secret refused");
            return respond(&mut stream, "403 Forbidden", "text/plain", b"forbidden");
        }
    }

    match path.as_str() {
        "/control" => control_connection(stream, &req, ctx),
        "/debug/stats" => {
            let body = ctx.shared.stats.lock().unwrap().to_string();
            respond(&mut stream, "200 OK", "application/json", body.as_bytes())
        }
        _ => {
            let body = match &ctx.shared.inspector {
                Some(i) => i.lock().unwrap().report().to_string(),
                None => "{}".into(),
            };
            respond(&mut stream, "200 OK", "application/json", body.as_bytes())
        }
    }
}

/// Counts garbage messages in a sliding-ish window.
struct Garbage {
    since: Instant,
    count: u32,
}

impl Garbage {
    /// Returns true when the limit is exceeded.
    fn hit(&mut self, now: Instant) -> bool {
        if now.duration_since(self.since) > GARBAGE_WINDOW {
            self.since = now;
            self.count = 0;
        }
        self.count += 1;
        self.count > GARBAGE_LIMIT
    }
}

fn control_connection(mut stream: TcpStream, req: &Request, ctx: &Ctx) -> std::io::Result<()> {
    let upgrade = req
        .header("Upgrade")
        .is_some_and(|u| u.eq_ignore_ascii_case("websocket"));
    let version = req.header("Sec-WebSocket-Version") == Some("13");
    let (true, true, Some(key)) = (upgrade, version, req.header("Sec-WebSocket-Key")) else {
        return respond(
            &mut stream,
            "400 Bad Request",
            "text/plain",
            b"websocket expected",
        );
    };
    let accept = tungstenite::handshake::derive_accept_key(key.as_bytes());
    let head = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    stream.write_all(head.as_bytes())?;
    stream.set_read_timeout(Some(POLL))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    stream.set_nodelay(true)?;

    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_WS_FRAME))
        .max_frame_size(Some(MAX_WS_FRAME));
    let mut ws = WebSocket::from_raw_socket(stream, Role::Server, Some(config));

    let conn = ctx.next_conn.fetch_add(1, Ordering::SeqCst);
    let cmd_tx = ctx.cmd_tx.lock().unwrap().clone();
    let (tx, rx) = mpsc::channel::<String>();
    if cmd_tx.send(Command::Attach { conn, events: tx }).is_err() {
        return Ok(());
    }
    info!("control connection {conn} opened");

    let mut garbage = Garbage {
        since: Instant::now(),
        count: 0,
    };
    let why = 'conn: loop {
        match ws.read() {
            Ok(Message::Text(text)) => match to_command(text.as_str(), ctx) {
                Ok(Some(cmd)) => {
                    if cmd_tx.send(Command::Node { conn, cmd }).is_err() {
                        break 'conn "media thread gone";
                    }
                }
                Ok(None) => {}
                Err(()) => {
                    if garbage.hit(Instant::now()) {
                        break 'conn "too many invalid messages";
                    }
                }
            },
            Ok(Message::Binary(_)) => {
                if garbage.hit(Instant::now()) {
                    break 'conn "too many invalid messages";
                }
            }
            Ok(Message::Close(_)) => break 'conn "closed by peer",
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => break 'conn "read failed",
        }
        loop {
            match rx.try_recv() {
                Ok(msg) => {
                    if ws.write(Message::text(msg)).is_err() {
                        break 'conn "write failed";
                    }
                }
                Err(TryRecvError::Empty) => break,
                // The media thread dropped our channel: a newer control connection took over.
                Err(TryRecvError::Disconnected) => break 'conn "replaced",
            }
        }
        match ws.flush() {
            Ok(()) => {}
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => break 'conn "write failed",
        }
    };
    let _ = cmd_tx.send(Command::Detach { conn });
    info!("control connection {conn} ended: {why}");
    let _ = ws.close(None);
    let _ = ws.flush();
    Ok(())
}

/// Turns one control message into a media thread command. `Ok(None)`: ignored (logged at
/// debug level); `Err`: garbage, counted against the connection.
fn to_command(text: &str, ctx: &Ctx) -> Result<Option<NodeCommand>, ()> {
    let msg = match control::parse(text) {
        Ok(m) => m,
        Err(MsgError::RejectSession { session, why }) => {
            info!("session {session} rejected: {why}");
            return Ok(Some(NodeCommand::Reject { session }));
        }
        Err(MsgError::Ignore(why)) => {
            debug!("control message ignored: {why}");
            return Ok(None);
        }
        Err(MsgError::Garbage(why)) => {
            debug!("control message ignored: {why}");
            return Err(());
        }
    };
    Ok(Some(match msg {
        NodeMsg::Join {
            session,
            room,
            peer,
            sdp,
            max_room_size,
        } => match sfu::prepare_join(&sdp, ctx.config.media_public, Instant::now()) {
            Ok((rtc, answer)) => NodeCommand::Join {
                session,
                room,
                peer,
                max_room_size,
                rtc: Box::new(rtc),
                answer,
            },
            Err(why) => {
                info!("session {session} rejected: {why}");
                NodeCommand::Reject { session }
            }
        },
        NodeMsg::Answer { session, sdp } => match SdpAnswer::from_sdp_string(&sdp) {
            Ok(answer) => NodeCommand::Answer { session, answer },
            Err(_) => {
                info!("session {session} rejected: unparsable answer");
                NodeCommand::Reject { session }
            }
        },
        NodeMsg::Layer {
            session,
            publisher,
            rid,
        } => NodeCommand::Layer {
            session,
            publisher,
            rid,
        },
        NodeMsg::Leave { session } => NodeCommand::Leave { session },
        NodeMsg::Kick { room, peer } => NodeCommand::Kick { room, peer },
        NodeMsg::CloseRoom { room } => NodeCommand::CloseRoom { room },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Secret;
    use std::net::SocketAddr;
    use std::sync::mpsc::Receiver;

    const SECRET: &str = "test-secret-0123456789abcdef-0123456789";

    fn start(debug: bool) -> (SocketAddr, Receiver<Command>) {
        str0m::crypto::from_feature_flags().install_process_default();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let config = Config {
            media_bind: "127.0.0.1:4421".parse().unwrap(),
            media_public: "127.0.0.1:4421".parse().unwrap(),
            control_bind: addr,
            secret: Secret::new(SECRET).unwrap(),
            max_sessions: 60,
            max_room_size: 30,
            max_ingress_kbps: 5000,
            debug,
            inspect: false,
        };
        let shared = Arc::new(Shared {
            inspector: None,
            stats: Mutex::new(serde_json::json!({ "sessions": 0 })),
        });
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || serve(listener, config, tx, shared));
        (addr, rx)
    }

    /// Sends a raw request and returns the response head and the stream.
    fn request(addr: SocketAddr, head: &str) -> (String, TcpStream) {
        let mut s = TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s.write_all(head.as_bytes()).unwrap();
        let mut buf = vec![];
        let mut b = [0u8; 1];
        while !buf.ends_with(b"\r\n\r\n") {
            if s.read(&mut b).unwrap() == 0 {
                break;
            }
            buf.push(b[0]);
        }
        (String::from_utf8(buf).unwrap(), s)
    }

    fn get(addr: SocketAddr, path: &str, extra: &str) -> String {
        request(
            addr,
            &format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n{extra}\r\n"),
        )
        .0
    }

    const UPGRADE: &str = "Upgrade: websocket\r\nConnection: Upgrade\r\n\
        Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n";

    fn status(head: &str) -> &str {
        head.split(' ').nth(1).unwrap_or_default()
    }

    #[test]
    fn health_auth_and_origin() {
        let (addr, _rx) = start(false);
        let bearer = format!("Authorization: Bearer {SECRET}\r\n");
        assert_eq!(status(&get(addr, "/health", "")), "200");
        assert_eq!(status(&get(addr, "/control", UPGRADE)), "401");
        assert_eq!(
            status(&get(
                addr,
                "/control",
                &format!("{UPGRADE}Authorization: Bearer wrong\r\n")
            )),
            "403"
        );
        assert_eq!(
            status(&get(
                addr,
                "/control",
                &format!("{UPGRADE}{bearer}Origin: http://localhost\r\n")
            )),
            "403"
        );
        assert_eq!(status(&get(addr, "/control", &bearer)), "400");
        assert_eq!(status(&get(addr, "/debug/stats", &bearer)), "404");
        assert_eq!(status(&get(addr, "/", "")), "404");
        let (head, _) = request(addr, "POST /control HTTP/1.1\r\nContent-Length: 0\r\n\r\n");
        assert_eq!(status(&head), "405");
    }

    #[test]
    fn debug_stats_need_the_bearer() {
        let (addr, _rx) = start(true);
        assert_eq!(status(&get(addr, "/debug/stats", "")), "401");
        let bearer = format!("Authorization: Bearer {SECRET}\r\n");
        assert_eq!(status(&get(addr, "/debug/stats", &bearer)), "200");
    }

    #[test]
    fn control_connection_forwards_commands_and_events() {
        let (addr, rx) = start(false);
        let (head, stream) = request(
            addr,
            &format!(
                "GET /control HTTP/1.1\r\nHost: x\r\n{UPGRADE}Authorization: Bearer {SECRET}\r\n\r\n"
            ),
        );
        assert_eq!(status(&head), "101");
        assert!(head.contains("Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo="));
        let mut ws = WebSocket::from_raw_socket(stream, Role::Client, None);

        let wait = Duration::from_secs(5);
        let Ok(Command::Attach { conn, events }) = rx.recv_timeout(wait) else {
            panic!("no attach");
        };

        // Garbage is ignored, a join with a bad offer is rejected, a kick is forwarded.
        ws.send(Message::text("garbage")).unwrap();
        ws.send(Message::text(
            r#"{"type":"join","session":"s1","room":"00000000-0000-0000-0000-000000000001","peer":"00000000-0000-0000-0000-000000000002","sdp":"v=0"}"#,
        ))
        .unwrap();
        ws.send(Message::text(
            r#"{"type":"kick","room":"00000000-0000-0000-0000-000000000001","peer":"00000000-0000-0000-0000-00000000000A"}"#,
        ))
        .unwrap();
        match rx.recv_timeout(wait) {
            Ok(Command::Node {
                conn: c,
                cmd: NodeCommand::Reject { session },
            }) => {
                assert_eq!((c, session.as_str()), (conn, "s1"));
            }
            _ => panic!("expected reject"),
        }
        match rx.recv_timeout(wait) {
            Ok(Command::Node {
                cmd: NodeCommand::Kick { room, peer },
                ..
            }) => {
                assert_eq!(room, "00000000-0000-0000-0000-000000000001");
                assert_eq!(peer, "00000000-0000-0000-0000-00000000000a");
            }
            _ => panic!("expected kick"),
        }

        // Events from the media thread reach Node.
        events
            .send(r#"{"type":"closed","session":"s1","reason":"rejected"}"#.into())
            .unwrap();
        let msg = ws.read().unwrap();
        assert!(msg.to_text().unwrap().contains("\"rejected\""));

        // Closing the connection detaches it.
        ws.close(None).unwrap();
        loop {
            match rx.recv_timeout(wait) {
                Ok(Command::Detach { conn: c }) => {
                    assert_eq!(c, conn);
                    break;
                }
                Ok(_) => {}
                Err(_) => panic!("no detach"),
            }
        }
    }
}

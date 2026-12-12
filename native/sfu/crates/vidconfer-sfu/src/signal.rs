//! Prototype signalling: a tiny HTTP server with one WebSocket endpoint (`/ws`), the static
//! test page and debug endpoints. Thread per connection, which is fine for a prototype with a
//! few dozen clients. In the product this part moves into the existing Node server (see
//! PROTOTYPE.md), and the SFU would only accept short-lived join tokens.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use str0m::Candidate;
use str0m::Rtc;
use str0m::change::{SdpAnswer, SdpOffer};
use tungstenite::protocol::{Role, WebSocketConfig};
use tungstenite::{Message, WebSocket};

use crate::Config;
use crate::sfu::{Command, Shared};

const MAX_CONNECTIONS: usize = 256;
const MAX_HEADER: usize = 16 * 1024;
const MAX_WS_MESSAGE: usize = 256 * 1024;

struct Ctx {
    config: Config,
    cmd_tx: Mutex<Sender<Command>>,
    shared: Arc<Shared>,
    connections: AtomicUsize,
    next_id: AtomicU64,
}

pub fn serve(config: Config, cmd_tx: Sender<Command>, shared: Arc<Shared>) {
    let listener = TcpListener::bind(config.http_bind).unwrap_or_else(|e| {
        error!("cannot bind TCP {}: {e}", config.http_bind);
        std::process::exit(1);
    });
    let ctx = Arc::new(Ctx {
        config,
        cmd_tx: Mutex::new(cmd_tx),
        shared,
        connections: AtomicUsize::new(0),
        next_id: AtomicU64::new(1),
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
    // GET requests only: no body is expected after the header.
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
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n\
         Cross-Origin-Opener-Policy: same-origin\r\nConnection: close\r\n\r\n",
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
        return respond(&mut stream, "405 Method Not Allowed", "text/plain", b"GET only");
    }
    // The query string is ignored by the server; secrets (the test key) live in the fragment,
    // which browsers never send.
    let path = req.path.split('?').next().unwrap_or("/").to_string();

    match path.as_str() {
        "/ws" => websocket(stream, &req, ctx),
        "/health" => respond(&mut stream, "200 OK", "text/plain", b"ok"),
        "/debug/stats" if ctx.config.debug => {
            let body = ctx.shared.stats.lock().unwrap().to_string();
            respond(&mut stream, "200 OK", "application/json", body.as_bytes())
        }
        "/debug/inspect" if ctx.config.inspect => {
            let body = match &ctx.shared.inspector {
                Some(i) => i.lock().unwrap().report().to_string(),
                None => "{}".into(),
            };
            respond(&mut stream, "200 OK", "application/json", body.as_bytes())
        }
        _ => static_file(&mut stream, &path, &ctx.config.web_dir),
    }
}

fn static_file(stream: &mut TcpStream, path: &str, dir: &Path) -> std::io::Result<()> {
    let name = if path == "/" { "index.html" } else { &path[1..] };
    let ok_name = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
        && !name.starts_with('.');
    let ctype = match name.rsplit('.').next() {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        _ => "",
    };
    if !ok_name || ctype.is_empty() {
        return respond(stream, "404 Not Found", "text/plain", b"not found");
    }
    match std::fs::read(dir.join(name)) {
        Ok(body) => respond(stream, "200 OK", ctype, &body),
        Err(_) => respond(stream, "404 Not Found", "text/plain", b"not found"),
    }
}

fn websocket(mut stream: TcpStream, req: &Request, ctx: &Ctx) -> std::io::Result<()> {
    let origin_ok = match req.header("Origin") {
        Some(o) => ctx.config.allowed_origins.iter().any(|a| a == o),
        None => false,
    };
    let key = req.header("Sec-WebSocket-Key");
    let upgrade = req
        .header("Upgrade")
        .is_some_and(|u| u.eq_ignore_ascii_case("websocket"));
    let (true, true, Some(key)) = (origin_ok, upgrade, key) else {
        return respond(&mut stream, "403 Forbidden", "text/plain", b"forbidden");
    };
    let accept = tungstenite::handshake::derive_accept_key(key.as_bytes());
    let head = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    stream.write_all(head.as_bytes())?;
    stream.set_read_timeout(Some(Duration::from_millis(20)))?;
    stream.set_nodelay(true)?;

    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_WS_MESSAGE))
        .max_frame_size(Some(MAX_WS_MESSAGE));
    let mut ws = WebSocket::from_raw_socket(stream, Role::Server, Some(config));

    let id = ctx.next_id.fetch_add(1, Ordering::SeqCst);
    let (tx, rx) = mpsc::channel::<String>();
    let cmd_tx = ctx.cmd_tx.lock().unwrap().clone();
    let mut joined = false;
    let started = Instant::now();

    'session: loop {
        match ws.read() {
            Ok(Message::Text(text)) => {
                let reply = handle_message(text.as_str(), id, &mut joined, ctx, &cmd_tx, &tx);
                match reply {
                    Ok(Some(v)) => {
                        if ws.send(Message::text(v.to_string())).is_err() {
                            break 'session;
                        }
                    }
                    Ok(None) => {}
                    Err(reason) => {
                        let _ = ws.send(Message::text(
                            json!({ "type": "error", "reason": reason }).to_string(),
                        ));
                        break 'session;
                    }
                }
            }
            Ok(Message::Close(_)) => break 'session,
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => break 'session,
        }
        if !joined && started.elapsed() > Duration::from_secs(30) {
            break 'session;
        }
        loop {
            match rx.try_recv() {
                Ok(msg) => {
                    let closed = msg.contains("\"closed\"");
                    if ws.send(Message::text(msg)).is_err() || closed {
                        break 'session;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break 'session,
            }
        }
    }
    if joined {
        let _ = cmd_tx.send(Command::Leave { id });
    }
    let _ = ws.close(None);
    let _ = ws.flush();
    Ok(())
}

fn valid_room(room: &str) -> bool {
    (1..=64).contains(&room.len())
        && room
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn handle_message(
    text: &str,
    id: u64,
    joined: &mut bool,
    ctx: &Ctx,
    cmd_tx: &Sender<Command>,
    tx: &Sender<String>,
) -> Result<Option<Value>, &'static str> {
    let msg: Value = serde_json::from_str(text).map_err(|_| "invalid json")?;
    match msg["type"].as_str() {
        Some("join") if !*joined => {
            let room = msg["room"].as_str().unwrap_or_default();
            if !valid_room(room) {
                return Err("invalid room");
            }
            let offer: SdpOffer =
                serde_json::from_value(msg["offer"].clone()).map_err(|_| "invalid offer")?;

            let mut rtc = Rtc::builder()
                .clear_codecs()
                .enable_opus(true, false)
                .enable_vp8(true)
                .build(Instant::now());
            let candidate =
                Candidate::host(ctx.config.media_public, "udp").map_err(|_| "bad candidate")?;
            rtc.add_local_candidate(candidate);
            let answer = rtc
                .sdp_api()
                .accept_offer(offer)
                .map_err(|_| "offer rejected")?;

            cmd_tx
                .send(Command::Join {
                    id,
                    room: room.to_string(),
                    rtc: Box::new(rtc),
                    ws: tx.clone(),
                })
                .map_err(|_| "sfu unavailable")?;
            *joined = true;
            let _ = tx.send(json!({ "type": "joined", "id": id }).to_string());
            Ok(Some(serde_json::to_value(&answer).map_err(|_| "answer")?))
        }
        Some("answer") if *joined => {
            let answer: SdpAnswer = serde_json::from_value(msg).map_err(|_| "invalid answer")?;
            cmd_tx
                .send(Command::Answer { id, answer })
                .map_err(|_| "sfu unavailable")?;
            Ok(None)
        }
        Some("layer") if *joined => {
            let publisher = msg["publisher"].as_u64().ok_or("invalid publisher")?;
            let rid = msg["rid"].as_str().unwrap_or_default();
            if !(1..=16).contains(&rid.len()) || !rid.chars().all(|c| c.is_ascii_alphanumeric())
            {
                return Err("invalid rid");
            }
            cmd_tx
                .send(Command::Layer {
                    id,
                    publisher,
                    rid: rid.to_string(),
                })
                .map_err(|_| "sfu unavailable")?;
            Ok(None)
        }
        Some("leave") => Err("bye"),
        _ => Err("unexpected message"),
    }
}

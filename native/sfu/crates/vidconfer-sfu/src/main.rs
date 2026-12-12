//! VidConfer SFU prototype.
//!
//! One UDP port carries all WebRTC media (ICE, DTLS, SRTP multiplexed, str0m in sans-IO
//! style). A small HTTP/WebSocket endpoint carries the prototype signalling and serves the
//! test page. Media stays end-to-end encrypted with SFrame inside the browsers; this process
//! never holds a media key. See `native/sfu/PROTOTYPE.md`.

#[macro_use]
extern crate tracing;

mod inspect;
mod sfu;
mod signal;

use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;

#[derive(Debug, Clone)]
pub struct Config {
    /// Address the UDP media socket binds to.
    pub media_bind: SocketAddr,
    /// Address announced to browsers as the single host candidate.
    pub media_public: SocketAddr,
    /// Address of the HTTP/WebSocket signalling endpoint.
    pub http_bind: SocketAddr,
    /// Directory with the static test page.
    pub web_dir: PathBuf,
    /// Exact origins allowed to open the signalling WebSocket.
    pub allowed_origins: Vec<String>,
    /// Expose `/debug/stats` (counters, process id).
    pub debug: bool,
    /// Record what the SFU can see of forwarded frames (`/debug/inspect`). Test only.
    pub inspect: bool,
}

fn usage() -> ! {
    eprintln!(
        "usage: vidconfer-sfu [--media 127.0.0.1:4421] [--public-ip IP] [--http 127.0.0.1:4422]\n\
         \x20                    [--web-dir DIR] [--allowed-origin URL]... [--debug] [--inspect]"
    );
    std::process::exit(2);
}

impl Config {
    fn from_args() -> Config {
        let mut media_bind: SocketAddr = "127.0.0.1:4421".parse().unwrap();
        let mut public_ip: Option<IpAddr> = None;
        let mut http_bind: SocketAddr = "127.0.0.1:4422".parse().unwrap();
        let mut web_dir = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../web"));
        let mut allowed_origins = vec![];
        let mut debug = false;
        let mut inspect = false;

        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            let mut value = || args.next().unwrap_or_else(|| usage());
            match arg.as_str() {
                "--media" => media_bind = value().parse().unwrap_or_else(|_| usage()),
                "--public-ip" => public_ip = Some(value().parse().unwrap_or_else(|_| usage())),
                "--http" => http_bind = value().parse().unwrap_or_else(|_| usage()),
                "--web-dir" => web_dir = PathBuf::from(value()),
                "--allowed-origin" => allowed_origins.push(value()),
                "--debug" => debug = true,
                "--inspect" => {
                    debug = true;
                    inspect = true;
                }
                _ => usage(),
            }
        }

        let media_public = SocketAddr::new(public_ip.unwrap_or(media_bind.ip()), media_bind.port());
        if media_public.ip().is_unspecified() {
            eprintln!("--public-ip is required when --media binds to an unspecified address");
            std::process::exit(2);
        }
        if allowed_origins.is_empty() {
            let port = http_bind.port();
            allowed_origins.push(format!("http://localhost:{port}"));
            allowed_origins.push(format!("http://127.0.0.1:{port}"));
        }

        Config {
            media_bind,
            media_public,
            http_bind,
            web_dir,
            allowed_origins,
            debug,
            inspect,
        }
    }
}

fn init_log() {
    use tracing_subscriber::{EnvFilter, fmt, prelude::*};
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("vidconfer_sfu=info,str0m=warn,dimpl=warn"));
    tracing_subscriber::registry()
        .with(fmt::layer().with_writer(std::io::stderr))
        .with(filter)
        .init();
}

fn main() {
    init_log();
    let config = Config::from_args();

    str0m::crypto::from_feature_flags().install_process_default();

    let socket = UdpSocket::bind(config.media_bind).unwrap_or_else(|e| {
        error!("cannot bind UDP {}: {e}", config.media_bind);
        std::process::exit(1);
    });

    let shared = Arc::new(sfu::Shared {
        inspector: config.inspect.then(|| Mutex::new(inspect::Inspector::default())),
        stats: Mutex::new(serde_json::json!({})),
    });

    let (cmd_tx, cmd_rx) = mpsc::channel::<sfu::Command>();
    let loop_shared = shared.clone();
    let media_public = config.media_public;
    thread::Builder::new()
        .name("media".into())
        .spawn(move || sfu::run(socket, media_public, cmd_rx, loop_shared))
        .expect("spawn media thread");

    info!(
        "media UDP {} (announced {}), signalling http://{}",
        config.media_bind, config.media_public, config.http_bind
    );
    if config.inspect {
        warn!("--inspect is on: frame samples are kept in memory for /debug/inspect (tests only)");
    }

    signal::serve(config, cmd_tx, shared);
}

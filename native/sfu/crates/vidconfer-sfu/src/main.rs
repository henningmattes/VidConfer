//! VidConfer SFU.
//!
//! One UDP port carries all WebRTC media (ICE, DTLS, SRTP multiplexed, str0m in sans-IO
//! style). Browsers never talk to this process except through that port: the Node app
//! authorizes participants and relays SDP over a loopback control WebSocket (`server.rs`,
//! protocol in `control.rs`). Media stays end-to-end encrypted with SFrame inside the
//! browsers; this process never holds a media key. See `native/sfu/PROTOTYPE.md`.

#[macro_use]
extern crate tracing;

mod config;
mod control;
mod ingress;
mod inspect;
mod registry;
mod server;
mod sfu;

use std::net::{TcpListener, UdpSocket};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;

use config::{Config, USAGE};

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
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return;
    }
    let config = Config::parse(
        args,
        |k| std::env::var(k).ok(),
        |p| std::fs::read_to_string(p),
    )
    .unwrap_or_else(|e| {
        eprintln!("vidconfer-sfu: {e}\n\n{USAGE}");
        std::process::exit(2);
    });
    init_log();

    // A panic anywhere (media loop or a control thread) ends the process: a half-working SFU
    // could miss revocations. The service manager restarts it; Node sees the control
    // connection drop and every session is gone.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        default_hook(info);
        error!("panic, exiting");
        std::process::exit(70);
    }));

    str0m::crypto::from_feature_flags().install_process_default();

    let socket = UdpSocket::bind(config.media_bind).unwrap_or_else(|e| {
        error!("cannot bind UDP {}: {e}", config.media_bind);
        std::process::exit(1);
    });
    let listener = TcpListener::bind(config.control_bind).unwrap_or_else(|e| {
        error!("cannot bind control {}: {e}", config.control_bind);
        std::process::exit(1);
    });

    let shared = Arc::new(sfu::Shared {
        inspector: config
            .inspect
            .then(|| Mutex::new(inspect::Inspector::default())),
        stats: Mutex::new(serde_json::json!({})),
    });
    let limits = sfu::Limits {
        max_sessions: config.max_sessions,
        max_room_size: config.max_room_size,
        max_ingress_kbps: config.max_ingress_kbps,
    };

    let (cmd_tx, cmd_rx) = mpsc::channel::<sfu::Command>();
    let loop_shared = shared.clone();
    let media_public = config.media_public;
    thread::Builder::new()
        .name("media".into())
        .spawn(move || sfu::run(socket, media_public, cmd_rx, loop_shared, limits))
        .expect("spawn media thread");

    info!(
        "media UDP {} (announced {}), control http://{} (max {} sessions, {} per room, {} kbit/s ingress per session)",
        config.media_bind,
        config.media_public,
        config.control_bind,
        config.max_sessions,
        config.max_room_size,
        config.max_ingress_kbps
    );
    if config.inspect {
        warn!("--inspect is on: frame samples are kept in memory for /debug/inspect (tests only)");
    }

    server::serve(listener, config, cmd_tx, shared);
}

//! vidconfer-p2p-probe: a headless native VidConfer guest.
//!
//! It joins a room through the regular relay with a guest invitation link, asks the host
//! for admission, proves its session key with a signed hello and exchanges a synthetic test
//! pattern (video) and a 440 Hz tone (audio) with every admitted participant over
//! libwebrtc. At the end it prints a JSON report to stdout.
//!
//! The invitation link is a secret (fragment parameters). Pass it on stdin
//! (`--invite-stdin`), in a file (`--invite-file`) or, for quick manual tests only, as the
//! last argument. It is never logged.

mod compat_tests;
mod media;
mod metrics;
mod session;

use std::io::Read;
use std::process::ExitCode;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use libwebrtc::prelude::*;
use serde_json::json;

const USAGE: &str = "\
usage: vidconfer-p2p-probe [options] (--invite-stdin | --invite-file PATH | INVITE_URL)

  --name NAME            display name (default: Rust-Probe)
  --password TEXT        conference password (or env VIDCONFER_PASSWORD)
  --role ROLE            offerer | answerer | random (default: random); forces the order of
                         the random peer id so this client makes / waits for the first offer
  --duration SECONDS     stay this long after remote video arrived (default: 20)
  --timeout SECONDS      give up without remote video after this long (default: 90)
  --size WxH             test pattern size (default: 320x180)
  --fps N                test pattern frame rate (default: 8)
  --min-frames N         exit with 2 unless at least N remote video frames arrived (default: 10)
  --report PATH          also write the JSON report to PATH
";

struct Args {
    invite: String,
    name: String,
    password: String,
    role: String,
    duration: u64,
    timeout: u64,
    width: u32,
    height: u32,
    fps: u32,
    min_frames: u64,
    report: Option<String>,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        invite: String::new(),
        name: "Rust-Probe".into(),
        password: std::env::var("VIDCONFER_PASSWORD").unwrap_or_default(),
        role: "random".into(),
        duration: 20,
        timeout: 90,
        width: 320,
        height: 180,
        fps: 8,
        min_frames: 10,
        report: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = || it.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--invite-stdin" => {
                let mut text = String::new();
                std::io::stdin().read_to_string(&mut text).map_err(|e| e.to_string())?;
                args.invite = text.trim().to_owned();
            }
            "--invite-file" => {
                args.invite = std::fs::read_to_string(value()?).map_err(|e| e.to_string())?.trim().to_owned();
            }
            "--name" => args.name = value()?,
            "--password" => args.password = value()?,
            "--role" => args.role = value()?,
            "--duration" => args.duration = value()?.parse().map_err(|_| "bad --duration")?,
            "--timeout" => args.timeout = value()?.parse().map_err(|_| "bad --timeout")?,
            "--fps" => args.fps = value()?.parse().map_err(|_| "bad --fps")?,
            "--min-frames" => args.min_frames = value()?.parse().map_err(|_| "bad --min-frames")?,
            "--report" => args.report = Some(value()?),
            "--size" => {
                let v = value()?;
                let (w, h) = v.split_once('x').ok_or("bad --size")?;
                args.width = w.parse().map_err(|_| "bad --size")?;
                args.height = h.parse().map_err(|_| "bad --size")?;
            }
            "-h" | "--help" => return Err(String::new()),
            other if !other.starts_with("--") => args.invite = other.to_owned(),
            other => return Err(format!("unknown option {other}")),
        }
    }
    if args.invite.is_empty() {
        return Err("an invitation link is required".into());
    }
    if !["offerer", "answerer", "random"].contains(&args.role.as_str()) {
        return Err("--role must be offerer, answerer or random".into());
    }
    Ok(args)
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(args) => args,
        Err(error) => {
            if !error.is_empty() {
                eprintln!("error: {error}");
            }
            eprint!("{USAGE}");
            return ExitCode::from(64);
        }
    };
    let process_start = metrics::sample();
    let invite = match vidconfer_protocol::parse_invite(&args.invite) {
        Ok(invite) => invite,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::from(64);
        }
    };
    if invite.host_private.is_some() {
        eprintln!("error: this is a host link; the probe joins as a guest only");
        return ExitCode::from(64);
    }
    let url = url_parts(&args.invite);
    let Some((origin, socket_url)) = url.map(|(origin, ws)| (origin, format!("{ws}/api/rooms/{}/socket", invite.room_id)))
    else {
        eprintln!("error: unsupported invitation URL");
        return ExitCode::from(64);
    };

    let mut identity = vidconfer_protocol::create_identity(&args.name);
    // The browser with the lower peer id creates the data channel and the first offer.
    // Forcing the first block of this client's random v4 id selects that role.
    match args.role.as_str() {
        "offerer" => identity.id.replace_range(..8, "00000000"),
        "answerer" => identity.id.replace_range(..8, "ffffffff"),
        _ => {}
    }
    eprintln!("probe peer {} joining room {} via {origin}", identity.id, invite.room_id);

    let factory = PeerConnectionFactory::default();
    let media = Arc::new(media::start(&factory, args.width, args.height, args.fps));
    let config = session::Config {
        invite,
        origin,
        socket_url,
        identity: identity.clone(),
        password: args.password.clone(),
        duration: Duration::from_secs(args.duration),
        timeout: Duration::from_secs(args.timeout),
    };
    let ready = metrics::sample();
    let outcome = session::Session::new(config, factory, media.clone()).run().await;
    let end = metrics::sample();

    let remote: Vec<_> = outcome
        .remote
        .iter()
        .map(|r| {
            json!({
                "kind": r.kind,
                "streamId": r.stream_id,
                "frames": r.frames.load(Ordering::Relaxed),
                "width": r.width.load(Ordering::Relaxed),
                "height": r.height.load(Ordering::Relaxed),
                "distinctPictures": if r.kind == "audio" { None } else { Some(r.distinct.load(Ordering::Relaxed)) },
                "audioEnergy": if r.kind == "audio" { Some(r.distinct.load(Ordering::Relaxed)) } else { None },
                "firstFrameMs": r.first_frame_ms.load(Ordering::Relaxed),
            })
        })
        .collect();
    let video_frames: u64 = outcome
        .remote
        .iter()
        .filter(|r| r.kind != "audio")
        .map(|r| r.frames.load(Ordering::Relaxed))
        .sum();
    // From the first decoded remote video frame (checked every 2 s) until the end.
    let call_cpu = outcome.call_started.map(|start| {
        json!({
            "seconds": end.at.duration_since(start.at).as_secs_f64(),
            "cpuPercentOfOneCore": metrics::percent_of_core(start, end),
        })
    });
    let report = json!({
        "ok": video_frames >= args.min_frames,
        "reason": outcome.reason,
        "peerId": identity.id,
        "role": args.role,
        "timeline": outcome.timeline,
        "sent": {
            "videoFrames": media.counters.video_frames.load(Ordering::Relaxed),
            "audioFrames10ms": media.counters.audio_frames.load(Ordering::Relaxed),
            "size": format!("{}x{}", args.width, args.height),
            "fps": args.fps,
        },
        "remoteTracks": remote,
        "peers": outcome.peers,
        "rtpStats": outcome.stats,
        "errors": outcome.errors,
        "process": {
            "cpuPercentOfOneCoreDuringSession": metrics::percent_of_core(ready, end),
            "cpuSecondsTotal": end.cpu_seconds,
            "cpuSecondsStartup": ready.cpu_seconds - process_start.cpu_seconds,
            "sessionSeconds": end.at.duration_since(ready.at).as_secs_f64(),
            "inCall": call_cpu,
            "logicalCores": metrics::logical_cores(),
            "peakWorkingSetBytes": metrics::peak_working_set(),
        },
        "elapsedMs": Instant::now().duration_since(process_start.at).as_millis() as u64,
    });
    let text = serde_json::to_string_pretty(&report).unwrap();
    println!("{text}");
    if let Some(path) = &args.report {
        if let Err(error) = std::fs::write(path, &text) {
            eprintln!("error: report not written: {error}");
        }
    }
    if video_frames >= args.min_frames {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    }
}

/// Origin (for the Origin header) and WebSocket base URL of an invitation link.
fn url_parts(link: &str) -> Option<(String, String)> {
    let (scheme, rest) = link.split_once("://")?;
    let authority = rest.split(['/', '#', '?']).next()?;
    let ws = match scheme {
        "https" => "wss",
        "http" => "ws",
        _ => return None,
    };
    Some((format!("{scheme}://{authority}"), format!("{ws}://{authority}")))
}

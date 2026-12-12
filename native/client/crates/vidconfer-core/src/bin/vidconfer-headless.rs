//! vidconfer-headless: the native client's core without a window, for automated interop
//! tests and diagnostics. It uses the same `Engine` as the Windows app: link check, admission
//! (including the waiting room), signed signalling, mesh, chat, mute requests and media.
//!
//! By default it sends a synthetic test pattern and a 440 Hz tone. The invitation link is a
//! secret: pass it on stdin (`--invite-stdin`) or in a file (`--invite-file`); it is never
//! logged. At the end a JSON report goes to stdout.

use std::io::Read;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use vidconfer_core::{Command, Engine, EngineOptions, MediaOptions, Stage};

const USAGE: &str = "\
usage: vidconfer-headless [options] (--invite-stdin | --invite-file PATH | INVITE_URL)
       vidconfer-headless --camera-test SECONDS

  --name NAME            display name (default: Windows-Test)
  --password TEXT        conference password (or env VIDCONFER_PASSWORD)
  --role ROLE            offerer | answerer | random (default: random)
  --duration SECONDS     stay this long after remote video arrived (default: 20)
  --timeout SECONDS      give up without remote video after this long (default: 90)
  --microphone on|off    microphone (test tone) at the start (default: on)
  --camera on|off        camera (test pattern) at the start (default: on)
  --script STEPS         comma-separated SECONDS:ACTION after remote video arrived, ACTION is
                         mic-on | mic-off | camera-on | camera-off | chat=TEXT | leave
  --size WxH             test pattern size (default: 640x360)
  --fps N                test pattern frame rate (default: 15)
  --min-frames N         exit with 2 unless at least N remote video frames arrived (default: 10)
  --report PATH          also write the JSON report to PATH
  --camera-test SECONDS  open the real camera (no call), report frames and size, exit
";

struct Args {
    invite: String,
    name: String,
    password: String,
    role: String,
    duration: u64,
    timeout: u64,
    microphone: bool,
    camera: bool,
    script: Vec<(f64, String)>,
    size: (u32, u32),
    fps: u32,
    min_frames: u64,
    report: Option<String>,
    camera_test: Option<u64>,
}

fn on_off(value: &str) -> Result<bool, String> {
    match value {
        "on" => Ok(true),
        "off" => Ok(false),
        _ => Err(format!("expected on or off, got {value}")),
    }
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        invite: String::new(),
        name: "Windows-Test".into(),
        password: std::env::var("VIDCONFER_PASSWORD").unwrap_or_default(),
        role: "random".into(),
        duration: 20,
        timeout: 90,
        microphone: true,
        camera: true,
        script: Vec::new(),
        size: (640, 360),
        fps: 15,
        min_frames: 10,
        report: None,
        camera_test: None,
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
                args.invite = std::fs::read_to_string(value()?).map_err(|e| e.to_string())?.trim().to_owned()
            }
            "--name" => args.name = value()?,
            "--password" => args.password = value()?,
            "--role" => args.role = value()?,
            "--duration" => args.duration = value()?.parse().map_err(|_| "bad --duration")?,
            "--timeout" => args.timeout = value()?.parse().map_err(|_| "bad --timeout")?,
            "--microphone" => args.microphone = on_off(&value()?)?,
            "--camera" => args.camera = on_off(&value()?)?,
            "--fps" => args.fps = value()?.parse().map_err(|_| "bad --fps")?,
            "--min-frames" => args.min_frames = value()?.parse().map_err(|_| "bad --min-frames")?,
            "--report" => args.report = Some(value()?),
            "--camera-test" => args.camera_test = Some(value()?.parse().map_err(|_| "bad --camera-test")?),
            "--size" => {
                let v = value()?;
                let (w, h) = v.split_once('x').ok_or("bad --size")?;
                args.size = (w.parse().map_err(|_| "bad --size")?, h.parse().map_err(|_| "bad --size")?);
            }
            "--script" => {
                for step in value()?.split(',').filter(|s| !s.is_empty()) {
                    let (at, action) = step.split_once(':').ok_or("bad --script step")?;
                    args.script.push((at.parse().map_err(|_| "bad --script time")?, action.to_owned()));
                }
                args.script.sort_by(|a, b| a.0.total_cmp(&b.0));
            }
            "-h" | "--help" => return Err(String::new()),
            other if !other.starts_with("--") => args.invite = other.to_owned(),
            other => return Err(format!("unknown option {other}")),
        }
    }
    if args.invite.is_empty() && args.camera_test.is_none() {
        return Err("an invitation link is required".into());
    }
    if !["offerer", "answerer", "random"].contains(&args.role.as_str()) {
        return Err("--role must be offerer, answerer or random".into());
    }
    Ok(args)
}

fn log(started: Instant, text: impl AsRef<str>) {
    eprintln!("[{:>7.3}s] {}", started.elapsed().as_secs_f64(), text.as_ref());
}

/// Opens the real camera through the same pipeline as a call, without joining anything.
fn camera_test(seconds: u64) -> ExitCode {
    let engine = Engine::new(EngineOptions::default(), Arc::new(|| {}));
    let cameras = vidconfer_core::camera::list_cameras();
    eprintln!("cameras: {:?}", cameras.iter().map(|c| &c.name).collect::<Vec<_>>());
    engine.set_camera(true);
    std::thread::sleep(Duration::from_secs(seconds));
    let preview = &engine.media().preview;
    let state = engine.media().state();
    let report = json!({
        "cameras": cameras.iter().map(|c| c.name.clone()).collect::<Vec<_>>(),
        "frames": preview.frames.load(Ordering::Relaxed),
        "changes": preview.changes.load(Ordering::Relaxed),
        "width": preview.width.load(Ordering::Relaxed),
        "height": preview.height.load(Ordering::Relaxed),
        "sent": engine.media().counters.video_frames_sent.load(Ordering::Relaxed),
        "error": state.camera_error,
        "audioDevices": {
            "available": state.audio_available,
            "microphones": engine.view().devices.microphones.iter().map(|d| d.name.clone()).collect::<Vec<_>>(),
            "speakers": engine.view().devices.speakers.iter().map(|d| d.name.clone()).collect::<Vec<_>>(),
        },
    });
    engine.shutdown();
    println!("{}", serde_json::to_string_pretty(&report).unwrap());
    if preview.frames.load(Ordering::Relaxed) > 0 { ExitCode::SUCCESS } else { ExitCode::from(2) }
}

fn main() -> ExitCode {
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
    if let Some(seconds) = args.camera_test {
        return camera_test(seconds);
    }
    let started = Instant::now();
    let options = EngineOptions {
        media: MediaOptions { synthetic: true, synthetic_size: args.size, synthetic_fps: args.fps },
        ..Default::default()
    };
    let engine = Engine::new(options, Arc::new(|| {}));
    engine.open_link(&args.invite);
    // Link check.
    loop {
        let (stage, error) = {
            let v = engine.view();
            (v.stage, v.error.clone())
        };
        match stage {
            Stage::Preview => break,
            Stage::Start => {
                eprintln!("error: {error}");
                return ExitCode::from(64);
            }
            _ => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    log(started, "room checked");
    if args.camera {
        engine.set_camera(true);
    }
    if args.microphone {
        engine.set_microphone(true);
    }
    let mut identity = vidconfer_core::protocol::create_identity(&args.name);
    // The participant with the lower peer id creates the data channel and the first offer.
    match args.role.as_str() {
        "offerer" => identity.id.replace_range(..8, "00000000"),
        "answerer" => identity.id.replace_range(..8, "ffffffff"),
        _ => {}
    }
    let peer_id = identity.id.clone();
    engine.join_as(identity, &args.password);

    let mut timeline = serde_json::Map::new();
    let mark = |name: &str, timeline: &mut serde_json::Map<String, Value>| {
        if !timeline.contains_key(name) {
            timeline.insert(name.into(), (started.elapsed().as_millis() as u64).into());
            log(started, name);
        }
    };
    let mut waiting_seen = false;
    let mut mute_notices = Vec::<String>::new();
    let mut video_since: Option<Instant> = None;
    let mut script = args.script.clone().into_iter().peekable();
    let mut chat_request = 0u64;
    let mut pending_chat: Option<(u64, String, Instant)> = None;
    let mut chats_sent = Vec::<String>::new();
    let mut statuses = Vec::<String>::new();
    let mut own_reason: Option<String> = None;
    let reason;
    let mut last_progress = Instant::now();
    let mut seen: Vec<(String, vidconfer_core::PeerView)> = Vec::new();
    loop {
        std::thread::sleep(Duration::from_millis(50));
        let (stage, remote_frames, chat_result) = {
            let v = engine.view();
            if v.in_waiting_room {
                waiting_seen = true;
            }
            if !v.status.is_empty() && statuses.last() != Some(&v.status) {
                statuses.push(v.status.clone());
            }
            if !v.mute_notice.is_empty() && mute_notices.last() != Some(&v.mute_notice) {
                mute_notices.push(v.mute_notice.clone());
            }
            if v.authenticated {
                mark("admittedMs", &mut timeline);
            }
            if v.peers.iter().any(|p| p.status == vidconfer_core::PeerStatus::Connected) {
                mark("peerConnectedMs", &mut timeline);
            }
            for p in v.peers.iter() {
                seen.retain(|(id, _)| *id != p.id);
                seen.push((p.id.clone(), p.clone()));
            }
            let frames: u64 =
                v.peers.iter().filter_map(|p| p.camera.as_ref()).map(|c| c.frames.load(Ordering::Relaxed)).sum();
            (v.stage, frames, v.chat_sent)
        };
        if stage == Stage::Left || stage == Stage::Preview {
            reason = if stage == Stage::Preview {
                format!("rejected: {}", engine.view().error)
            } else {
                own_reason.clone().unwrap_or_else(|| engine.view().left_reason.clone())
            };
            break;
        }
        if remote_frames > 0 && video_since.is_none() {
            mark("firstRemoteVideoMs", &mut timeline);
            video_since = Some(Instant::now());
        }
        if last_progress.elapsed() >= Duration::from_secs(5) {
            last_progress = Instant::now();
            let v = engine.view();
            let peers: Vec<String> = v.peers.iter().map(|p| format!("{}={:?}/{:?}", p.name, p.status, p.route)).collect();
            log(started, format!("peers [{}], remote video frames {remote_frames}", peers.join(", ")));
        }
        match video_since {
            None => {
                if started.elapsed() > Duration::from_secs(args.timeout) {
                    own_reason = Some("timeout before remote video arrived".into());
                    engine.leave();
                }
            }
            Some(since) => {
                let t = since.elapsed().as_secs_f64();
                while script.peek().is_some_and(|(at, _)| *at <= t) {
                    let (_, action) = script.next().unwrap();
                    log(started, format!("script: {}", action.split('=').next().unwrap_or_default()));
                    match action.as_str() {
                        "mic-on" => engine.set_microphone(true),
                        "mic-off" => engine.set_microphone(false),
                        "camera-on" => engine.set_camera(true),
                        "camera-off" => engine.set_camera(false),
                        "leave" => engine.leave(),
                        other => {
                            if let Some(text) = other.strip_prefix("chat=") {
                                chat_request += 1;
                                pending_chat = Some((chat_request, text.to_owned(), Instant::now()));
                                engine.command(Command::SendChat { request: chat_request, text: text.to_owned() });
                            }
                        }
                    }
                }
                if since.elapsed() > Duration::from_secs(args.duration) && engine.in_call() {
                    own_reason.get_or_insert("finished".into());
                    engine.leave();
                }
            }
        }
        // A chat that could not be sent yet (no open channel) is retried for 30 seconds.
        if let (Some((request, text, first)), Some((answered, ok))) = (pending_chat.clone(), chat_result) {
            if answered == request {
                if ok {
                    chats_sent.push(text);
                    pending_chat = None;
                } else if first.elapsed() < Duration::from_secs(30) {
                    std::thread::sleep(Duration::from_millis(500));
                    chat_request += 1;
                    pending_chat = Some((chat_request, text.clone(), first));
                    engine.command(Command::SendChat { request: chat_request, text });
                } else {
                    pending_chat = None;
                }
            }
        }
    }
    log(started, format!("left: {reason}"));
    let v = engine.view();
    let peers: Vec<Value> = v
        .peers
        .iter()
        .map(|p| json!({ "id": p.id, "name": p.name, "role": p.role, "status": p.status, "route": p.route }))
        .collect();
    let remote_frames: u64 = seen.iter().filter_map(|(_, p)| p.camera.as_ref()).map(|c| c.frames.load(Ordering::Relaxed)).sum();
    let report = json!({
        "ok": remote_frames >= args.min_frames || reason == "finished",
        "reason": reason,
        "leftReason": v.left_reason,
        "peerId": peer_id,
        "role": args.role,
        "timeline": timeline,
        "waitingRoomSeen": waiting_seen,
        "statuses": statuses,
        "muteNotices": mute_notices,
        "certificates": v.certificates,
        "relayConnections": v.relay_connections,
        "inviteRenewals": v.invite_renewals,
        // Only a hash: the link itself is a secret.
        "guestLinkHash": v.guest_link.as_deref().map(vidconfer_core::protocol::secret_hash),
        "chatSent": chats_sent,
        "chat": v.chat,
        "errors": v.errors,
        "sent": {
            "videoFrames": engine.media().counters.video_frames_sent.load(Ordering::Relaxed),
            "audioFrames10ms": engine.media().counters.audio_frames_sent.load(Ordering::Relaxed),
            "microphoneOn": engine.media().state().microphone_on,
        },
        "remote": remote_report(&seen),
        "peersAtEnd": peers,
        "elapsedMs": started.elapsed().as_millis() as u64,
    });
    drop(v);
    engine.shutdown();
    let text = serde_json::to_string_pretty(&report).unwrap();
    println!("{text}");
    if let Some(path) = &args.report {
        if let Err(error) = std::fs::write(path, &text) {
            eprintln!("error: report not written: {error}");
        }
    }
    if report["ok"] == true { ExitCode::SUCCESS } else { ExitCode::from(2) }
}

/// Remote media of every participant seen during the call (the view drops participants
/// when they or this client leave; the slots keep their counters).
fn remote_report(seen: &[(String, vidconfer_core::PeerView)]) -> Value {
    Value::Array(
        seen.iter()
            .map(|(_, p)| {
                json!({
                    "name": p.name,
                    "videoFrames": p.camera.as_ref().map(|c| c.frames.load(Ordering::Relaxed)).unwrap_or(0),
                    "videoChanges": p.camera.as_ref().map(|c| c.changes.load(Ordering::Relaxed)).unwrap_or(0),
                    "width": p.camera.as_ref().map(|c| c.width.load(Ordering::Relaxed)).unwrap_or(0),
                    "height": p.camera.as_ref().map(|c| c.height.load(Ordering::Relaxed)).unwrap_or(0),
                    "audioFrames": p.level.frames.load(Ordering::Relaxed),
                    "audioEnergy": p.level.energy.load(Ordering::Relaxed),
                    "microphoneOn": p.microphone_on,
                    "cameraOn": p.camera_on,
                })
            })
            .collect(),
    )
}
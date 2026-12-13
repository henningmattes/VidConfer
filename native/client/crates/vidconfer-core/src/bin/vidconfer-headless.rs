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
use vidconfer_core::quality::ResolutionChoice;
use vidconfer_core::{Command, Engine, EngineOptions, MediaOptions, Stage, background, screen};

const USAGE: &str = "\
usage: vidconfer-headless [options] (--invite-stdin | --invite-file PATH | INVITE_URL)
       vidconfer-headless [options] --create-room SERVER --invite-out PATH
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
  --share SOURCE         share a screen from the start: synthetic | monitor:N | window:TITLE
                         (N counts from 0 = primary monitor, TITLE is a case-insensitive part)
  --share-synthetic      the same as --share synthetic (moving 1280x720 test screen)
  --share-monitor N      the same as --share monitor:N
  --share-window TITLE   the same as --share window:TITLE
                         --script also knows share=SOURCE and share-stop (stops all shares)
  --screen-test SECONDS  capture --screen-target (default monitor:0) with Windows Graphics
                         Capture without any call, report frames and size, send nothing, exit
  --list-sources         print the monitors and windows that could be shared, exit
  --background SPEC      replace the camera background: none | blur | color:#rrggbb | image:PATH
                         (without it the camera is sent unprocessed, as before);
                         --script also knows background=SPEC
  --model-delay SECONDS  hold the segmentation model back this long (loading phase)
  --person PATH          draw this picture (e.g. tests/fixtures/astronaut.png) into the test
                         pattern, bottom centre
  --resolution CHOICE    sending resolution like the web app: auto | 360p | 540p | 720p
                         (default: auto); --script also knows resolution=CHOICE. Changes of
                         the sending profile are logged and listed in the report (quality)

Whiteboard script actions (board coordinates 0..10000 on both axes, COLOR 0..4 =
Schwarz, Rot, Blau, Grün, Orange, WIDTH 0..1 = Dünn, Dick):
  wb-line=X1;Y1;X2;Y2[;COLOR;WIDTH]   draw a straight stroke like a pointer would (16 steps)
  wb-undo | wb-erase=X;Y | wb-clear   undo the own newest stroke, erase at a point, clear for
                                      everybody (host only; a guest is refused locally)
  wb-raw-line=X1;Y1;X2;Y2[;COLOR;WIDTH]  send a stroke without the local checks (shows that
                                      receivers enforce the host-signed mode themselves)
The whiteboard section of the report lists the board at the end, its history and who drew what.

Host (with a host link, or after --create-room):
  --create-room SERVER   create a room on SERVER (e.g. http://localhost:4880) and join as host
  --room-title TEXT      its title (default: Windows-Raum)
  --room-password TEXT   its conference password (default: none)
  --waiting-room on|off  new guests wait for admission (default: off)
  --basic-user NAME      login for a reverse proxy in front of /api/rooms (HTTP Basic Auth);
                         the password comes from env VIDCONFER_BASIC_PASSWORD
  --invite-out PATH      write the guest invitation link of the room to PATH (a secret)
  --host-script STEPS    comma-separated SECONDS:ACTION counted from joining; an action about a
                         participant waits up to 60 s until that participant is there. ACTION is
                         admit=NAME | admit-all | deny=NAME | deny-renew=NAME | remove=NAME |
                         mute=NAME | mute-all | lock | unlock | end | renew-link |
                         waiting-room=on|off | chat-mode=all|host|off | wb-mode=all|host|off |
                         delete-chat=TEXT (a message of another participant with this text)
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
    share: Option<String>,
    screen_test: Option<u64>,
    screen_target: String,
    list_sources: bool,
    background: Option<background::BackgroundChoice>,
    model_delay: f64,
    person: Option<String>,
    resolution: ResolutionChoice,
    create_room: Option<String>,
    room_title: String,
    room_password: String,
    waiting_room: bool,
    basic_user: String,
    invite_out: Option<String>,
    host_script: Vec<(f64, String)>,
}

fn resolution(value: &str) -> Result<ResolutionChoice, String> {
    ResolutionChoice::parse(value).ok_or_else(|| format!("unknown resolution {value:?} (auto | 360p | 540p | 720p)"))
}

/// The sending quality: the choice, the current profile and every change.
fn quality_report(engine: &Engine) -> Value {
    let media = engine.media();
    let p = media.profile();
    json!({
        "choice": media.resolution().as_str(),
        "profile": { "width": p.width, "height": p.height, "frameRate": p.frame_rate, "bitrate": p.bitrate },
        "reason": media.quality_reason(),
        "changes": media.quality_changes().iter().map(quality_change).collect::<Vec<_>>(),
        "lastSample": media.last_network_sample().map(|s| json!({
            "peers": s.peers,
            "availableBitrate": s.available,
            "loss": s.loss,
            "limited": s.limited,
            "limitation": s.limitation,
            "roundTripMs": s.round_trip_ms,
            "framesPerSecond": s.frames_per_second,
            "sendWidth": s.send_width,
            "sendHeight": s.send_height,
        })),
    })
}

fn quality_change(c: &vidconfer_core::media::QualityChange) -> Value {
    json!({
        "atMs": c.at_ms,
        "choice": c.choice.as_str(),
        "level": c.level,
        "width": c.profile.width,
        "height": c.profile.height,
        "frameRate": c.profile.frame_rate,
        "bitrate": c.profile.bitrate,
        "reason": c.reason,
    })
}

/// The background replacement for `--background` (None: unprocessed camera).
fn background_for(args: &Args) -> Option<Arc<background::Background>> {
    let choice = args.background.clone()?;
    let options =
        background::BackgroundOptions { model_delay: Duration::from_secs_f64(args.model_delay), ..Default::default() };
    Some(background::Background::with_options(choice, options))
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
        share: None,
        screen_test: None,
        screen_target: "monitor:0".into(),
        list_sources: false,
        background: None,
        model_delay: 0.0,
        person: None,
        resolution: ResolutionChoice::Auto,
        create_room: None,
        room_title: "Windows-Raum".into(),
        room_password: String::new(),
        waiting_room: false,
        basic_user: String::new(),
        invite_out: None,
        host_script: Vec::new(),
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
            "--share" => args.share = Some(value()?),
            "--share-synthetic" => args.share = Some("synthetic".into()),
            "--share-monitor" => args.share = Some(format!("monitor:{}", value()?)),
            "--share-window" => args.share = Some(format!("window:{}", value()?)),
            "--screen-test" => args.screen_test = Some(value()?.parse().map_err(|_| "bad --screen-test")?),
            "--screen-target" => args.screen_target = value()?,
            "--list-sources" => args.list_sources = true,
            "--background" => args.background = Some(background::BackgroundChoice::parse(&value()?)?),
            "--model-delay" => args.model_delay = value()?.parse().map_err(|_| "bad --model-delay")?,
            "--person" => args.person = Some(value()?),
            "--resolution" => args.resolution = resolution(&value()?)?,
            "--create-room" => args.create_room = Some(value()?),
            "--room-title" => args.room_title = value()?,
            "--room-password" => args.room_password = value()?,
            "--waiting-room" => args.waiting_room = on_off(&value()?)?,
            "--basic-user" => args.basic_user = value()?,
            "--invite-out" => args.invite_out = Some(value()?),
            "--host-script" => {
                for step in value()?.split(',').filter(|s| !s.is_empty()) {
                    let (at, action) = step.split_once(':').ok_or("bad --host-script step")?;
                    args.host_script.push((at.parse().map_err(|_| "bad --host-script time")?, action.to_owned()));
                }
                args.host_script.sort_by(|a, b| a.0.total_cmp(&b.0));
            }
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
    if args.invite.is_empty()
        && args.create_room.is_none()
        && args.camera_test.is_none()
        && args.screen_test.is_none()
        && !args.list_sources
    {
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
fn camera_test(seconds: u64, background: Option<Arc<background::Background>>, choice: ResolutionChoice) -> ExitCode {
    let engine = Engine::new(EngineOptions { background, ..Default::default() }, Arc::new(|| {}));
    engine.media().set_resolution(choice);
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
        "background": engine.background().map(|b| b.report()),
        "quality": quality_report(&engine),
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

/// `synthetic`, `monitor:N` (0 = primary) or `window:TITLE` (case-insensitive part).
fn resolve_source(spec: &str) -> Result<screen::ShareSource, String> {
    if spec == "synthetic" {
        return Ok(screen::synthetic_source());
    }
    if let Some(n) = spec.strip_prefix("monitor:") {
        let index: usize = n.parse().map_err(|_| format!("bad monitor index {n}"))?;
        return screen::list_monitors().into_iter().nth(index).ok_or_else(|| format!("no monitor {index}"));
    }
    if let Some(title) = spec.strip_prefix("window:") {
        return screen::find_window(title).ok_or_else(|| format!("no shareable window with a title containing {title:?}"));
    }
    Err(format!("unknown share source {spec:?} (synthetic | monitor:N | window:TITLE)"))
}

fn source_json(s: &screen::ShareSource) -> Value {
    json!({ "kind": format!("{:?}", s.kind), "label": s.label, "detail": s.detail })
}

fn list_sources() -> ExitCode {
    let report = json!({
        "supported": screen::capture_supported(),
        "monitors": screen::list_monitors().iter().map(source_json).collect::<Vec<_>>(),
        "windows": screen::list_windows().iter().map(source_json).collect::<Vec<_>>(),
    });
    println!("{}", serde_json::to_string_pretty(&report).unwrap());
    ExitCode::SUCCESS
}

/// Captures a screen or window through the same capture code as a share, without joining
/// anything and without sending.
fn screen_test(seconds: u64, target: &str) -> ExitCode {
    let source = match resolve_source(target) {
        Ok(source) => source,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::from(2);
        }
    };
    eprintln!("capturing {:?} ({}) for {seconds} s", source.label, source.detail);
    let slot = vidconfer_core::VideoSlot::new();
    let ended = Arc::new(std::sync::Mutex::new(None::<String>));
    let (sink, end) = (slot.clone(), ended.clone());
    let started = Instant::now();
    let first = Arc::new(std::sync::Mutex::new(None::<u64>));
    let first_sink = first.clone();
    let capture = screen::ScreenCapture::start(
        source.target.clone(),
        screen::SCREEN_FPS,
        Box::new(move |buffer| {
            first_sink.lock().unwrap().get_or_insert(started.elapsed().as_millis() as u64);
            sink.publish(vidconfer_core::YuvFrame::from_i420(&buffer));
        }),
        Box::new(move |reason| *end.lock().unwrap() = Some(reason)),
    );
    std::thread::sleep(Duration::from_secs(seconds));
    drop(capture);
    let frames = slot.frames.load(Ordering::Relaxed);
    let report = json!({
        "supported": screen::capture_supported(),
        "source": source_json(&source),
        "seconds": seconds,
        "frames": frames,
        "changes": slot.changes.load(Ordering::Relaxed),
        "width": slot.width.load(Ordering::Relaxed),
        "height": slot.height.load(Ordering::Relaxed),
        "firstFrameMs": *first.lock().unwrap(),
        "ended": *ended.lock().unwrap(),
    });
    println!("{}", serde_json::to_string_pretty(&report).unwrap());
    if frames > 0 { ExitCode::SUCCESS } else { ExitCode::from(2) }
}

/// A received screen share, followed over the whole call.
struct SeenScreen {
    peer: String,
    label: String,
    slot: Arc<vidconfer_core::VideoSlot>,
    first_ms: u64,
    removed_ms: Option<u64>,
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
        return camera_test(seconds, background_for(&args), args.resolution);
    }
    if let Some(path) = &args.person {
        match background::picture::load_image(std::path::Path::new(path)) {
            Ok(picture) => vidconfer_core::synthetic::set_overlay(Some(picture)),
            Err(error) => {
                eprintln!("error: --person: {error}");
                return ExitCode::from(64);
            }
        }
    }
    if args.list_sources {
        return list_sources();
    }
    if let Some(seconds) = args.screen_test {
        return screen_test(seconds, &args.screen_target);
    }
    let started = Instant::now();
    let options = EngineOptions {
        media: MediaOptions { synthetic: true, synthetic_size: args.size, synthetic_fps: args.fps },
        background: background_for(&args),
        ..Default::default()
    };
    let mut background_switches: Vec<Value> = Vec::new();
    let engine = Engine::new(options, Arc::new(|| {}));
    match &args.create_room {
        Some(server) => engine.create_room(vidconfer_core::link::NewRoom {
            server: server.clone(),
            user: args.basic_user.clone(),
            login_password: std::env::var("VIDCONFER_BASIC_PASSWORD").unwrap_or_default(),
            title: args.room_title.clone(),
            password: args.room_password.clone(),
            duration_minutes: 60,
            waiting_room: args.waiting_room,
        }),
        None => engine.open_link(&args.invite),
    }
    // Link check or room creation.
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
    let is_host = engine.host_link().is_some();
    if let Some(path) = &args.invite_out {
        match engine.guest_link() {
            Some(link) => {
                if let Err(error) = std::fs::write(path, link) {
                    eprintln!("error: --invite-out: {error}");
                    return ExitCode::from(64);
                }
            }
            None => log(started, "--invite-out needs a host link or --create-room"),
        }
    }
    engine.media().set_resolution(args.resolution);
    if args.camera {
        engine.set_camera(true);
    }
    if args.microphone {
        engine.set_microphone(true);
    }
    // Own shares started in this run (their counters outlive the share).
    let mut own_shares: Vec<vidconfer_core::media::LocalShare> = Vec::new();
    let start_share = |spec: &str, own_shares: &mut Vec<vidconfer_core::media::LocalShare>| {
        match resolve_source(spec).and_then(|source| engine.media().start_share(&source)) {
            Ok(id) => {
                own_shares.extend(engine.media().local_shares().into_iter().filter(|s| s.id == id));
                log(started, format!("sharing {spec}"));
            }
            Err(error) => log(started, format!("share {spec} failed: {error}")),
        }
    };
    if let Some(spec) = &args.share {
        start_share(spec, &mut own_shares);
    }
    let mut screens_seen: Vec<SeenScreen> = Vec::new();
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
    let mut board_history: Vec<Value> = Vec::new();
    let mut board_revision = 0u64;
    let mut board_max = 0usize;
    let mut board_announcements: Vec<String> = Vec::new();
    let mut quality_logged = 0usize;
    let joined_at = Instant::now();
    let mut host_steps: std::collections::VecDeque<(f64, String)> = args.host_script.clone().into();
    let mut host_done: Vec<Value> = Vec::new();
    let mut waiting_names: Vec<String> = Vec::new();
    loop {
        std::thread::sleep(Duration::from_millis(50));
        let changes = engine.media().quality_changes();
        for c in changes.iter().skip(quality_logged) {
            let p = c.profile;
            let why = if c.reason.is_empty() { String::new() } else { format!(" ({})", c.reason) };
            log(started, format!("sending {}x{} at {} fps, {} kbit/s: {} {}{why}", p.width, p.height, p.frame_rate, p.bitrate / 1000, c.choice.as_str(), c.level));
        }
        quality_logged = changes.len();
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
            for w in &v.waiting {
                if !waiting_names.contains(&w.name) {
                    waiting_names.push(w.name.clone());
                    log(started, format!("waiting room: {}", w.name));
                }
            }
            if v.peers.iter().any(|p| p.status == vidconfer_core::PeerStatus::Connected) {
                mark("peerConnectedMs", &mut timeline);
            }
            for p in v.peers.iter() {
                seen.retain(|(id, _)| *id != p.id);
                seen.push((p.id.clone(), p.clone()));
            }
            let board = &v.whiteboard;
            if board.revision != board_revision {
                board_revision = board.revision;
                board_max = board_max.max(board.strokes.len());
                if board_history.len() < 500 {
                    board_history.push(json!({
                        "atMs": started.elapsed().as_millis() as u64,
                        "strokes": board.strokes.len(),
                        "own": board.own,
                    }));
                }
            }
            let announcement = board.announcement.trim_end_matches('\u{a0}');
            if !announcement.is_empty() && board_announcements.last().map(String::as_str) != Some(announcement) {
                log(started, format!("whiteboard: {announcement}"));
                board_announcements.push(announcement.to_owned());
            }
            let now_ms = started.elapsed().as_millis() as u64;
            let current: Vec<(String, vidconfer_core::view::ScreenView)> =
                v.peers.iter().flat_map(|p| p.screens.iter().map(|s| (p.name.clone(), s.clone()))).collect();
            for (peer, screen) in &current {
                if !screens_seen.iter().any(|s| Arc::ptr_eq(&s.slot, &screen.video)) {
                    log(started, format!("remote screen from {peer}: {}", screen.label));
                    screens_seen.push(SeenScreen {
                        peer: peer.clone(),
                        label: screen.label.clone(),
                        slot: screen.video.clone(),
                        first_ms: now_ms,
                        removed_ms: None,
                    });
                }
            }
            for s in screens_seen.iter_mut() {
                let present = current.iter().any(|(_, c)| Arc::ptr_eq(&c.video, &s.slot));
                if !present && s.removed_ms.is_none() {
                    log(started, format!("remote screen removed: {}", s.label));
                    s.removed_ms = Some(now_ms);
                }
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
        // Host steps: due ones run once their participant is there (at most 60 s late).
        while let Some((at, action)) = host_steps.front().cloned() {
            let t = joined_at.elapsed().as_secs_f64();
            if at > t {
                break;
            }
            match host_action(&engine, &action) {
                Ok(true) => {
                    log(started, format!("host: {}", action.split('=').next().unwrap_or_default()));
                    host_done.push(json!({ "action": action, "atMs": started.elapsed().as_millis() as u64 }));
                    host_steps.pop_front();
                }
                Ok(false) if t - at < 60.0 => break,
                Ok(false) => {
                    log(started, format!("host: {action} gave up"));
                    host_steps.pop_front();
                }
                Err(error) => {
                    log(started, format!("host: {error}"));
                    host_steps.pop_front();
                }
            }
        }
        if remote_frames > 0 && video_since.is_none() {
            mark("firstRemoteVideoMs", &mut timeline);
            video_since = Some(Instant::now());
        }
        if last_progress.elapsed() >= Duration::from_secs(5) {
            last_progress = Instant::now();
            let v = engine.view();
            let peers: Vec<String> = v.peers.iter().map(|p| format!("{}={:?}/{:?}", p.name, p.status, p.route)).collect();
            let sending = engine.media().last_network_sample().map(|s| format!(", sending {}x{} at {:.0} fps, available {:.0} kbit/s, loss {:.3}, limitation {:?}", s.send_width, s.send_height, s.frames_per_second, s.available.unwrap_or(0.0) / 1000.0, s.loss, s.limitation)).unwrap_or_default();
            log(started, format!("peers [{}], remote video frames {remote_frames}{sending}", peers.join(", ")));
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
                        "share-stop" => engine.media().stop_all_shares(),
                        other => {
                            if let Some(spec) = other.strip_prefix("share=") {
                                start_share(spec, &mut own_shares);
                            } else if let Some(spec) = other.strip_prefix("resolution=") {
                                match resolution(spec) {
                                    Ok(choice) => {
                                        engine.media().set_resolution(choice);
                                    }
                                    Err(error) => log(started, error),
                                }
                            } else if let Some(spec) = other.strip_prefix("background=") {
                                match (engine.background(), background::BackgroundChoice::parse(spec)) {
                                    (Some(b), Ok(choice)) => {
                                        b.set_choice(choice);
                                        background_switches.push(json!({
                                            "atMs": started.elapsed().as_millis() as u64,
                                            "atEpochMs": vidconfer_core::media::now_us() / 1000,
                                            "spec": spec,
                                        }));
                                    }
                                    (None, _) => log(started, "background switch needs --background"),
                                    (_, Err(error)) => log(started, error),
                                }
                            } else if other.starts_with("wb-") {
                                if let Err(error) = whiteboard_action(&engine, other) {
                                    log(started, format!("whiteboard: {error}"));
                                }
                            } else if let Some(text) = other.strip_prefix("chat=") {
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
            "screens": own_shares.iter().map(|s| json!({
                "label": s.label,
                "frames": s.frames_sent.load(Ordering::Relaxed),
                "width": s.preview.width.load(Ordering::Relaxed),
                "height": s.preview.height.load(Ordering::Relaxed),
            })).collect::<Vec<_>>(),
            "sharesAtEnd": engine.media().local_shares().len(),
        },
        "shareNotice": engine.media().take_share_notice(),
        "background": engine.background().map(|b| b.report()),
        "backgroundSwitches": background_switches,
        "quality": quality_report(&engine),
        "remote": remote_report(&seen),
        "remoteScreens": screens_seen.iter().map(|s| json!({
            "peer": s.peer,
            "label": s.label,
            "frames": s.slot.frames.load(Ordering::Relaxed),
            "changes": s.slot.changes.load(Ordering::Relaxed),
            "width": s.slot.width.load(Ordering::Relaxed),
            "height": s.slot.height.load(Ordering::Relaxed),
            "firstSeenMs": s.first_ms,
            "removedMs": s.removed_ms,
        })).collect::<Vec<_>>(),
        "peersAtEnd": peers,
        "host": {
            "isHost": is_host,
            "waitingSeen": waiting_names,
            "actions": host_done,
            "locked": v.locked,
            "waitingRoom": v.waiting_room,
            "chatMode": v.chat_mode,
            "unverified": v.state_unverified,
        },
        "toasts": v.toasts,
        "whiteboard": whiteboard_report(&v.whiteboard, &seen, &peer_id, &args.name, board_max, &board_history, &board_announcements),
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

/// One `--host-script` action. Ok(false): its participant is not there (yet).
fn host_action(engine: &Engine, action: &str) -> Result<bool, String> {
    use vidconfer_core::HostCommand as H;
    use vidconfer_core::protocol::{ChatMode, WhiteboardMode};
    let (name, value) = action.split_once('=').map(|(a, b)| (a, Some(b))).unwrap_or((action, None));
    let v = engine.view();
    let waiting = |n: &str| v.waiting.iter().find(|w| w.name == n).map(|w| w.id.clone());
    let peer = |n: &str| v.peers.iter().find(|p| p.name == n).map(|p| p.id.clone());
    let mode = |m: Option<&str>| match m {
        Some("all") => Ok((ChatMode::All, WhiteboardMode::All)),
        Some("host") => Ok((ChatMode::Host, WhiteboardMode::Host)),
        Some("off") => Ok((ChatMode::Off, WhiteboardMode::Off)),
        _ => Err(format!("{action}: expected all, host or off")),
    };
    let command = match (name, value) {
        ("admit", Some(n)) => waiting(n).map(H::Admit),
        ("deny", Some(n)) => waiting(n).map(H::Deny),
        ("deny-renew", Some(n)) => waiting(n).map(H::DenyAndRenew),
        ("admit-all", None) => (!v.waiting.is_empty()).then_some(H::AdmitAll),
        ("remove", Some(n)) => peer(n).map(H::Remove),
        ("mute", Some(n)) => v.peers.iter().find(|p| p.name == n && p.microphone_on).map(|p| H::Mute(p.id.clone())),
        ("mute-all", None) => Some(H::MuteAll),
        ("lock", None) => Some(H::Lock(true)),
        ("unlock", None) => Some(H::Lock(false)),
        ("end", None) => Some(H::End),
        ("renew-link", None) => Some(H::RenewLink),
        ("waiting-room", Some(on)) => Some(H::WaitingRoom(on == "on")),
        ("chat-mode", m) => Some(H::Chat(mode(m)?.0)),
        ("wb-mode", m) => Some(H::Whiteboard(mode(m)?.1)),
        ("delete-chat", Some(text)) => v.chat.iter().find(|e| !e.own && !e.deleted && e.text == text).map(|e| H::DeleteChat(e.key.clone())),
        _ => return Err(format!("unknown host action {action}")),
    };
    drop(v);
    Ok(match command {
        Some(command) => {
            engine.host(command);
            true
        }
        None => false,
    })
}

/// `wb-line=…`, `wb-raw-line=…`, `wb-undo`, `wb-erase=X;Y`, `wb-clear`.
fn whiteboard_action(engine: &Engine, action: &str) -> Result<(), String> {
    let numbers = |spec: &str| -> Result<Vec<f64>, String> {
        spec.split(';').map(|n| n.trim().parse::<f64>().map_err(|_| format!("bad number {n:?} in {action}"))).collect()
    };
    let line = |spec: &str| -> Result<([f64; 4], u8, u8), String> {
        let n = numbers(spec)?;
        if n.len() != 4 && n.len() != 6 {
            return Err(format!("{action}: expected X1;Y1;X2;Y2[;COLOR;WIDTH]"));
        }
        let (color, width) = if n.len() == 6 { (n[4] as u8, n[5] as u8) } else { (0, 0) };
        Ok(([n[0], n[1], n[2], n[3]], color, width))
    };
    const STEPS: usize = 16;
    let at = |p: [f64; 4], i: usize| {
        let t = i as f64 / STEPS as f64;
        (p[0] + (p[2] - p[0]) * t, p[1] + (p[3] - p[1]) * t)
    };
    if let Some(spec) = action.strip_prefix("wb-line=") {
        // Like a pointer: the first point, then movements every 25 ms, then release.
        let (p, color, width) = line(spec)?;
        engine.command(Command::WhiteboardBegin { color, width, x: p[0], y: p[1] });
        for i in 1..=STEPS {
            std::thread::sleep(Duration::from_millis(25));
            engine.command(Command::WhiteboardExtend(vec![at(p, i)]));
        }
        engine.command(Command::WhiteboardEnd);
    } else if let Some(spec) = action.strip_prefix("wb-raw-line=") {
        let (p, color, width) = line(spec)?;
        let points: Vec<u16> = (0..=STEPS)
            .flat_map(|i| {
                let (x, y) = at(p, i);
                vidconfer_core::whiteboard::board_point(x, y)
            })
            .collect();
        let message = json!({
            "type": "wb-stroke", "id": uuid_v4(), "part": 0, "color": color, "width": width, "points": points,
        });
        engine.command(Command::WhiteboardSendUnchecked(message));
    } else if let Some(spec) = action.strip_prefix("wb-erase=") {
        let n = numbers(spec)?;
        let [x, y] = n[..] else { return Err(format!("{action}: expected X;Y")) };
        engine.command(Command::WhiteboardErase { x, y });
    } else if action == "wb-undo" {
        engine.command(Command::WhiteboardUndo);
    } else if action == "wb-clear" {
        engine.command(Command::WhiteboardClear);
    } else {
        return Err(format!("unknown whiteboard action {action}"));
    }
    Ok(())
}

fn uuid_v4() -> String {
    // A fresh identity carries random v4 ids; borrowing one avoids another dependency here.
    vidconfer_core::protocol::create_identity("x").session
}

/// The board at the end: who drew how many strokes, the last strokes, and its history.
fn whiteboard_report(
    board: &vidconfer_core::whiteboard::WhiteboardView,
    seen: &[(String, vidconfer_core::PeerView)],
    me: &str,
    my_name: &str,
    max: usize,
    history: &[Value],
    announcements: &[String],
) -> Value {
    let name = |author: &str| {
        if author == me {
            my_name.to_owned()
        } else {
            seen.iter().find(|(id, _)| id == author).map(|(_, p)| p.name.clone()).unwrap_or_default()
        }
    };
    let role = |author: &str| seen.iter().find(|(id, _)| id == author).map(|(_, p)| p.role);
    let mut authors: Vec<(String, usize)> = Vec::new();
    for s in board.strokes.iter() {
        match authors.iter_mut().find(|(a, _)| *a == s.author) {
            Some(entry) => entry.1 += 1,
            None => authors.push((s.author.clone(), 1)),
        }
    }
    let stroke = |s: &vidconfer_core::whiteboard::Stroke| {
        let n = s.points.len();
        json!({
            "author": name(&s.author),
            "own": s.author == me,
            "role": role(&s.author),
            "color": s.color,
            "width": s.width,
            "points": n / 2,
            "first": [s.points[0], s.points[1]],
            "last": [s.points[n - 2], s.points[n - 1]],
        })
    };
    let skip = board.strokes.len().saturating_sub(10);
    json!({
        "mode": board.mode,
        "mayDraw": board.may_draw,
        "strokes": board.strokes.len(),
        "own": board.own,
        "maxStrokes": max,
        "full": board.full,
        "loading": board.loading,
        "activity": board.activity,
        "refused": board.refused,
        "clears": board.clears,
        "sent": board.sent,
        "byAuthor": authors.iter().map(|(a, n)| json!({ "author": name(a), "own": a == me, "role": role(a), "strokes": n })).collect::<Vec<_>>(),
        "last": board.strokes.iter().skip(skip).map(|s| stroke(s)).collect::<Vec<_>>(),
        "history": history,
        "announcements": announcements,
    })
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
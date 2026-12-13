//! Core of the native VidConfer client for Windows.
//!
//! [`Engine`] owns the tokio runtime, libwebrtc's peer connection factory and the local media.
//! It checks an invitation link, keeps the camera preview, starts a [`session::Session`] for a
//! call and publishes everything the interface shows in a [`View`]. The egui application and
//! the headless test client use exactly this API.
//!
//! Media encryption: like the browser in P2P mode, media is protected end to end by WebRTC
//! DTLS-SRTP between the two devices. The DTLS fingerprints travel in signed SDP (VC-SIGNAL)
//! and are bound to the host-admitted session keys; the relay and a TURN server only see
//! encrypted packets. The browser's P2P mode uses no SFrame/insertable streams, so neither
//! does this client.

pub mod background;
pub mod camera;
#[cfg(test)]
mod compat_tests;
pub mod link;
pub mod media;
pub mod quality;
pub mod screen;
pub mod session;
pub mod synthetic;
pub mod video;
pub mod view;
pub mod whiteboard;

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use libwebrtc::prelude::*;
use tokio::sync::mpsc;

pub use link::Link;
pub use media::{LocalMedia, MediaOptions};
pub use session::{Command, HostCommand, HostStart, Outcome};
pub use video::{VideoSlot, YuvFrame};
pub use view::{ChatEntry, PeerStatus, PeerView, RoomInfo, Route, Stage, View};
pub use vidconfer_protocol as protocol;

pub type Repaint = Arc<dyn Fn() + Send + Sync>;

/// The view plus the interface's repaint callback.
pub struct Shared {
    view: Mutex<View>,
    pub repaint: Repaint,
}

impl Shared {
    pub fn update(&self, f: impl FnOnce(&mut View)) {
        f(&mut self.view.lock().unwrap());
        (self.repaint)();
    }
    pub fn view(&self) -> MutexGuard<'_, View> {
        self.view.lock().unwrap()
    }
}

pub struct EngineOptions {
    pub media: MediaOptions,
    /// Camera processor, used when `background` is not set.
    pub processor: media::ProcessorFactory,
    /// Background replacement; its processor then handles every camera frame.
    pub background: Option<Arc<background::Background>>,
}

/// The background replacement's average time per composed frame since the last call, like the
/// browser's `workerMs` (only while a replacement is chosen and frames are composed).
fn background_load_probe(background: Arc<background::Background>) -> media::LoadProbe {
    use std::sync::atomic::Ordering::Relaxed;
    let mut last = (0u64, 0u64);
    Box::new(move || {
        let now = (background.stats.compose_us.load(Relaxed), background.stats.composed_frames.load(Relaxed));
        let (micros, frames) = (now.0.saturating_sub(last.0), now.1.saturating_sub(last.1));
        last = now;
        (background.choice().replaces() && frames > 0).then(|| micros as f64 / frames as f64 / 1000.0)
    })
}

impl Default for EngineOptions {
    fn default() -> Self {
        EngineOptions { media: MediaOptions::default(), processor: Arc::new(|| Box::new(media::PassThrough)), background: None }
    }
}

struct Call {
    commands: mpsc::UnboundedSender<Command>,
}

pub struct Engine {
    runtime: tokio::runtime::Runtime,
    factory: PeerConnectionFactory,
    media: Arc<LocalMedia>,
    background: Option<Arc<background::Background>>,
    shared: Arc<Shared>,
    link: Mutex<Option<Link>>,
    /// With a host link: the room state the host session starts from.
    host_start: Mutex<Option<session::HostStart>>,
    call: Mutex<Option<Call>>,
    /// Increases with every link check, so a late answer for an old link is ignored.
    generation: std::sync::atomic::AtomicU64,
}

impl Engine {
    pub fn new(options: EngineOptions, repaint: Repaint) -> Arc<Engine> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("vidconfer-core")
            .enable_all()
            .build()
            .expect("tokio runtime");
        let factory = PeerConnectionFactory::default();
        let processor = match &options.background {
            Some(background) => {
                background.set_on_change(repaint.clone());
                background.processor_factory()
            }
            None => options.processor,
        };
        let media = LocalMedia::new(factory.clone(), options.media, runtime.handle().clone(), repaint.clone(), processor);
        if let Some(background) = &options.background {
            media.set_load_probe(background_load_probe(background.clone()));
        }
        let shared = Arc::new(Shared { view: Mutex::new(View::default()), repaint });
        let engine = Arc::new(Engine {
            runtime,
            factory,
            media,
            background: options.background,
            shared,
            link: Mutex::new(None),
            host_start: Mutex::new(None),
            call: Mutex::new(None),
            generation: Default::default(),
        });
        engine.refresh_devices();
        engine
    }

    pub fn media(&self) -> &Arc<LocalMedia> {
        &self.media
    }

    /// The background replacement, if the engine was created with one.
    pub fn background(&self) -> Option<&Arc<background::Background>> {
        self.background.as_ref()
    }

    pub fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }

    pub fn view(&self) -> MutexGuard<'_, View> {
        self.shared.view()
    }

    pub fn runtime(&self) -> &tokio::runtime::Handle {
        self.runtime.handle()
    }

    /// Enumerates cameras and audio devices in the background.
    pub fn refresh_devices(self: &Arc<Self>) {
        let engine = self.clone();
        self.runtime.spawn_blocking(move || {
            let devices = engine.media.devices();
            engine.shared.update(|v| v.devices = devices);
        });
    }

    /// Checks an invitation link (`loadRoom`): parses it, asks the relay for the room and
    /// continues with the preview. Errors stay on the start page.
    pub fn open_link(self: &Arc<Self>, text: &str) {
        let generation = self.generation.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        let link = match link::parse_link(text) {
            Ok(link) => link,
            Err(error) => {
                self.shared.update(|v| {
                    v.stage = Stage::Start;
                    v.error = error;
                });
                return;
            }
        };
        self.shared.update(|v| {
            v.stage = Stage::Checking;
            v.error.clear();
        });
        let engine = self.clone();
        self.runtime.spawn_blocking(move || {
            let result = link::fetch_room(&link);
            if engine.generation.load(std::sync::atomic::Ordering::Relaxed) != generation {
                return;
            }
            match result {
                Ok((room, host)) => {
                    *engine.link.lock().unwrap() = Some(link);
                    *engine.host_start.lock().unwrap() = host;
                    engine.shared.update(|v| {
                        v.room = Some(room);
                        v.stage = Stage::Preview;
                        v.error.clear();
                    });
                }
                Err(error) => engine.shared.update(|v| {
                    v.stage = Stage::Start;
                    v.error = error;
                }),
            }
        });
    }

    /// Back to the start page (another link).
    pub fn reset(&self) {
        self.leave();
        self.generation.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        *self.link.lock().unwrap() = None;
        *self.host_start.lock().unwrap() = None;
        self.shared.update(|v| {
            v.stage = Stage::Start;
            v.room = None;
            v.error.clear();
            v.reset_call();
        });
    }

    /// Creates a room as its host (`create()`): continues with the preview of the new room;
    /// errors stay on the start page.
    pub fn create_room(self: &Arc<Self>, new: link::NewRoom) {
        let generation = self.generation.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        self.shared.update(|v| {
            v.stage = Stage::Creating;
            v.error.clear();
        });
        let engine = self.clone();
        self.runtime.spawn_blocking(move || {
            let result = link::create_room(&new);
            if engine.generation.load(std::sync::atomic::Ordering::Relaxed) != generation {
                return;
            }
            match result {
                Ok((link, room, host)) => {
                    *engine.link.lock().unwrap() = Some(link);
                    *engine.host_start.lock().unwrap() = Some(host);
                    engine.shared.update(|v| {
                        v.room = Some(room);
                        v.stage = Stage::Preview;
                        v.error.clear();
                    });
                }
                Err(error) => engine.shared.update(|v| {
                    v.stage = Stage::Start;
                    v.error = error;
                }),
            }
        });
    }

    /// The link of the room on the preview page: for a host the host link (to keep), else
    /// nothing. Never logged.
    pub fn host_link(&self) -> Option<String> {
        let link = self.link.lock().unwrap();
        let link = link.as_ref().filter(|l| l.is_host())?;
        vidconfer_protocol::invite_url(&link.invite, &link.origin, true).ok()
    }

    /// The guest invitation link of the room on the preview page, for a host.
    pub fn guest_link(&self) -> Option<String> {
        let link = self.link.lock().unwrap();
        let link = link.as_ref().filter(|l| l.is_host())?;
        vidconfer_protocol::invite_url(&link.invite, &link.origin, false).ok()
    }

    /// Sends a host action to the running call.
    pub fn host(&self, command: HostCommand) {
        self.command(Command::Host(command));
    }

    /// `join()`: a fresh identity (key pair, peer and session id) for every join.
    pub fn join(self: &Arc<Self>, name: &str, password: &str) {
        self.join_as(vidconfer_protocol::create_identity(name), password);
    }

    /// Joins with a prepared identity (the headless client fixes the first block of its
    /// random peer id to choose who makes the first offer).
    pub fn join_as(self: &Arc<Self>, identity: vidconfer_protocol::PeerIdentity, password: &str) {
        if self.call.lock().unwrap().is_some() {
            return;
        }
        let Some(link) = self.link.lock().unwrap().clone() else { return };
        let expires_at = self.view().room.as_ref().map(|r| r.expires_at).unwrap_or(0);
        let host_start = self.host_start.lock().unwrap().clone();
        let (commands, receiver) = mpsc::unbounded_channel();
        *self.call.lock().unwrap() = Some(Call { commands });
        let display = identity.name.clone();
        self.shared.update(|v| {
            v.reset_call();
            v.name = display;
            v.stage = Stage::Call;
            v.error.clear();
            v.call_started = Some(Instant::now());
        });
        let session = session::Session::new(
            session::SessionConfig { link, identity, password: password.to_owned(), expires_at, host_start },
            self.factory.clone(),
            self.media.clone(),
            self.shared.clone(),
            receiver,
            self.runtime.handle().clone(),
        );
        let engine = self.clone();
        self.runtime.spawn(async move {
            let (outcome, link, host_start) = session.run().await;
            // A rejoin uses the renewed link and, for a host, the latest room state.
            if engine.link.lock().unwrap().as_ref().is_some_and(|l| l.invite.room_id == link.invite.room_id) {
                *engine.link.lock().unwrap() = Some(link);
                *engine.host_start.lock().unwrap() = host_start;
            }
            // Shares belong to the call (the browser drops them when it leaves).
            engine.media.stop_all_shares();
            engine.call.lock().unwrap().take();
            engine.shared.update(|v| match outcome.rejected {
                Some(error) => {
                    v.stage = Stage::Preview;
                    v.error = error;
                    v.reset_call();
                }
                None => {
                    v.stage = Stage::Left;
                    v.left_reason = outcome.reason;
                    v.peers.clear();
                }
            });
        });
    }

    pub fn command(&self, command: Command) {
        if let Some(call) = self.call.lock().unwrap().as_ref() {
            let _ = call.commands.send(command);
        }
    }

    pub fn in_call(&self) -> bool {
        self.call.lock().unwrap().is_some()
    }

    pub fn leave(&self) {
        self.command(Command::Leave);
    }

    pub fn set_microphone(&self, on: bool) {
        self.media.set_microphone(on, None);
    }

    pub fn set_camera(&self, on: bool) {
        self.media.set_camera(on, None);
    }

    /// Ends a running call (with its `leave` announcement) and stops all devices.
    pub fn shutdown(&self) {
        if self.in_call() {
            self.leave();
            let deadline = Instant::now() + std::time::Duration::from_millis(1500);
            while self.in_call() && Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
        self.media.shutdown();
    }
}

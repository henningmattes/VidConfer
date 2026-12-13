//! What the user interface shows: one [`View`] behind a mutex, updated by the session and
//! the engine. The interface reads it every frame; video frames live in [`VideoSlot`]s.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::Instant;

use serde::Serialize;
use vidconfer_protocol::{ChatMode, Role};

use crate::media::Devices;
use crate::video::VideoSlot;
use crate::whiteboard::WhiteboardView;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    /// Enter or paste an invitation link.
    Start,
    /// The link is being checked with the relay.
    Checking,
    /// A new room is being created on the server.
    Creating,
    /// Camera and microphone check, name and password.
    Preview,
    Call,
    Left,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PeerStatus {
    Authenticating,
    Connecting,
    Connected,
    Disconnected,
    Failed,
}

/// How the media path runs once connected (from the selected ICE candidate pair).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Route {
    Direct,
    Relay,
}

/// Recent audio level of a participant, 0..=1 (RMS), for the speaking indicator.
#[derive(Default, Debug)]
pub struct AudioLevel {
    bits: AtomicU32,
    /// Audio frames received in total, and their summed energy (tests).
    pub frames: AtomicU64,
    pub energy: AtomicU64,
}

impl AudioLevel {
    pub fn set(&self, level: f32) {
        self.bits.store(level.to_bits(), Ordering::Relaxed);
    }
    pub fn get(&self) -> f32 {
        f32::from_bits(self.bits.load(Ordering::Relaxed))
    }
}

#[derive(Clone)]
pub struct ScreenView {
    pub label: String,
    pub video: Arc<VideoSlot>,
}

#[derive(Clone)]
pub struct PeerView {
    pub id: String,
    /// From the host-signed admission, never from a message.
    pub name: String,
    pub role: Role,
    pub status: PeerStatus,
    pub route: Option<Route>,
    pub microphone_on: bool,
    pub camera_on: bool,
    pub camera: Option<Arc<VideoSlot>>,
    pub screens: Vec<ScreenView>,
    pub level: Arc<AudioLevel>,
    /// "Nur für mich stummschalten": this device does not play the participant's audio.
    pub locally_muted: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChatEntry {
    pub key: String,
    pub id: String,
    pub from: String,
    pub name: String,
    pub host: bool,
    #[serde(rename = "self")]
    pub own: bool,
    /// Milliseconds since the epoch.
    pub at: i64,
    pub text: String,
    pub deleted: bool,
}

/// A guest in the waiting room, as the host sees it (name from the invitation proof).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WaitingGuest {
    pub id: String,
    pub name: String,
    /// Milliseconds since the epoch.
    pub since: i64,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomInfo {
    pub id: String,
    pub title: String,
    /// Milliseconds since the epoch.
    pub expires_at: i64,
    pub password_required: bool,
    pub locked: bool,
}

pub struct View {
    pub stage: Stage,
    /// Error on the start page (link) or the preview page (join).
    pub error: String,
    pub room: Option<RoomInfo>,
    pub name: String,
    /// Status line in the call (connecting, waiting room, relay interrupted …).
    pub status: String,
    pub signal_online: bool,
    pub authenticated: bool,
    pub in_waiting_room: bool,
    pub host_online: bool,
    pub locked: bool,
    pub chat_mode: ChatMode,
    pub peers: Vec<PeerView>,
    pub chat: Vec<ChatEntry>,
    /// Counts incoming chat messages, for the unread badge.
    pub chat_incoming: u64,
    /// Text for the screen-reader announcement of the newest message.
    pub chat_announcement: String,
    /// Result of the last `SendChat` command: (request id, sent).
    pub chat_sent: Option<(u64, bool)>,
    pub mute_notice: String,
    pub left_reason: String,
    /// Short notices (toasts) for the interface, oldest first.
    pub toasts: VecDeque<String>,
    /// The guest invitation link with the current secrets, if this device may pass it on.
    pub guest_link: Option<String>,
    pub call_started: Option<Instant>,
    pub devices: Devices,
    /// Protocol problems (rejected messages) since joining; for diagnostics and tests.
    pub errors: Vec<String>,
    /// Admission certificates installed in this call (1 + renewals).
    pub certificates: u32,
    /// How often the relay connection was established in this call (1 + reconnects).
    pub relay_connections: u32,
    /// Host commands that renewed the invitation (removal or `rotate`) in this call.
    pub invite_renewals: u32,
    /// The shared whiteboard (strokes, mode, hints).
    pub whiteboard: WhiteboardView,
    /// This device is the host of the call (joined with the host link).
    pub host: bool,
    /// Host only: the host link with the current secrets (to keep or to open elsewhere).
    pub host_link: Option<String>,
    /// Host only: guests waiting for a decision, oldest first.
    pub waiting: Vec<WaitingGuest>,
    /// Host-signed setting: new guests wait for admission.
    pub waiting_room: bool,
    /// Host only: the restored settings carry no host signature and may be outdated.
    pub state_unverified: bool,
}

impl Default for View {
    fn default() -> Self {
        View {
            stage: Stage::Start,
            error: String::new(),
            room: None,
            name: String::new(),
            status: String::new(),
            signal_online: false,
            authenticated: false,
            in_waiting_room: false,
            host_online: false,
            locked: false,
            chat_mode: ChatMode::All,
            peers: Vec::new(),
            chat: Vec::new(),
            chat_incoming: 0,
            chat_announcement: String::new(),
            chat_sent: None,
            mute_notice: String::new(),
            left_reason: String::new(),
            toasts: VecDeque::new(),
            guest_link: None,
            call_started: None,
            devices: Devices::default(),
            errors: Vec::new(),
            certificates: 0,
            relay_connections: 0,
            invite_renewals: 0,
            whiteboard: WhiteboardView::default(),
            host: false,
            host_link: None,
            waiting: Vec::new(),
            waiting_room: false,
            state_unverified: false,
        }
    }
}

impl View {
    pub fn notify(&mut self, text: impl Into<String>) {
        let text = text.into();
        if self.toasts.back() != Some(&text) {
            self.toasts.push_back(text);
        }
        while self.toasts.len() > 5 {
            self.toasts.pop_front();
        }
    }

    /// Resets everything that belongs to one call.
    pub fn reset_call(&mut self) {
        self.status.clear();
        self.signal_online = false;
        self.authenticated = false;
        self.in_waiting_room = false;
        self.host_online = false;
        self.peers.clear();
        self.chat.clear();
        self.chat_incoming = 0;
        self.chat_announcement.clear();
        self.chat_sent = None;
        self.mute_notice.clear();
        self.call_started = None;
        self.errors.clear();
        self.certificates = 0;
        self.relay_connections = 0;
        self.invite_renewals = 0;
        self.whiteboard = WhiteboardView::default();
        self.host = false;
        self.host_link = None;
        self.waiting.clear();
        self.waiting_room = false;
        self.state_unverified = false;
    }
}

//! Sending profile of the camera, ported from apps/web/src/media/quality.ts.
//!
//! Like the browser, the user chooses the sending resolution: a fixed level (360p, 540p,
//! 720p) or "auto" ([`AutoQuality`]), which steps through the same ladder from the room size,
//! the network statistics of the last seconds, the time background replacement needs per
//! frame and the camera's own resolution. The large-room limits apply on top, so in rooms with
//! more than eight participants the client sends no more than a browser does.
//!
//! Everything here is pure logic without devices or WebRTC objects, except
//! [`network_sample`], which reads the statistics report of one peer connection the way
//! mesh.ts `collectStats()` does.

use libwebrtc::stats::{IceCandidatePairState, QualityLimitationReason, RtcStats};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Profile {
    pub width: u32,
    pub height: u32,
    pub frame_rate: u32,
    /// Upper limit per receiving peer in bit/s.
    pub bitrate: u64,
}

/// `LADDER` from quality.ts, from low to high. 1080p is deliberately missing: every peer
/// connection encodes separately, so it would multiply upload and encoder load.
pub const LADDER: [Profile; 4] = [
    Profile { width: 320, height: 180, frame_rate: 8, bitrate: 100_000 },
    Profile { width: 640, height: 360, frame_rate: 15, bitrate: 300_000 },
    Profile { width: 960, height: 540, frame_rate: 15, bitrate: 500_000 },
    Profile { width: 1280, height: 720, frame_rate: 20, bitrate: 800_000 },
];

/// Names of the ladder levels, as in quality.ts.
pub const LEVEL_NAMES: [&str; 4] = ["180p", "360p", "540p", "720p"];

/// Level "auto" starts at (540p), like `new AutoQuality()`.
pub const DEFAULT_LEVEL: usize = 2;

/// Screen shares from other participants are limited by the sender; audio has a fixed budget.
pub const AUDIO_BITRATE: u64 = 40_000;

/// The user's choice of sending resolution (`ResolutionChoice` in quality.ts).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ResolutionChoice {
    #[default]
    Auto,
    P360,
    P540,
    P720,
}

impl ResolutionChoice {
    /// `RESOLUTION_CHOICES`, in the order of the web app's selector.
    pub const ALL: [ResolutionChoice; 4] =
        [ResolutionChoice::Auto, ResolutionChoice::P360, ResolutionChoice::P540, ResolutionChoice::P720];

    /// The stored value, the same strings as the web app's `vidconfer-resolution`.
    pub fn as_str(self) -> &'static str {
        match self {
            ResolutionChoice::Auto => "auto",
            ResolutionChoice::P360 => "360p",
            ResolutionChoice::P540 => "540p",
            ResolutionChoice::P720 => "720p",
        }
    }

    /// `isResolutionChoice(value)`: anything else is not a choice.
    pub fn parse(value: &str) -> Option<ResolutionChoice> {
        ResolutionChoice::ALL.into_iter().find(|c| c.as_str() == value)
    }

    /// The option labels of the web app's selector "Kameraauflösung" (App.vue).
    pub fn label(self) -> &'static str {
        match self {
            ResolutionChoice::Auto => "Auto (empfohlen)",
            ResolutionChoice::P360 => "360p (640 × 360)",
            ResolutionChoice::P540 => "540p (960 × 540)",
            ResolutionChoice::P720 => "720p (1280 × 720)",
        }
    }

    /// The ladder index of a fixed level; `None` for "auto".
    pub fn level(self) -> Option<usize> {
        match self {
            ResolutionChoice::Auto => None,
            ResolutionChoice::P360 => Some(1),
            ResolutionChoice::P540 => Some(2),
            ResolutionChoice::P720 => Some(3),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Room {
    pub participants: usize,
    pub open_microphones: usize,
    pub microphone_on: bool,
}

impl Default for Room {
    fn default() -> Self {
        Room { participants: 1, open_microphones: 0, microphone_on: false }
    }
}

/// `roomLimit(room, microphoneOn)`: none up to eight participants, above that the sparse
/// large-room profiles, which still depend on the microphone.
pub fn room_limit(room: Room, microphone_on: bool) -> Option<Profile> {
    if room.participants <= 8 {
        return None;
    }
    let p = |width, height, frame_rate, bitrate| Some(Profile { width, height, frame_rate, bitrate });
    if room.participants > 16 && room.open_microphones > 12 {
        return if microphone_on { p(384, 216, 3, 120_000) } else { p(320, 180, 2, 40_000) };
    }
    if room.participants > 16 && room.open_microphones > 4 {
        return if microphone_on { p(384, 216, 6, 180_000) } else { p(320, 180, 5, 60_000) };
    }
    if microphone_on { p(640, 360, 12, 500_000) } else { p(320, 180, 5, 100_000) }
}

/// `limit(level, cap)`: at or above the limit the large-room profile applies unchanged.
pub fn limit(level: Profile, cap: Option<Profile>) -> Profile {
    match cap {
        None => level,
        Some(cap) if level.width >= cap.width => cap,
        Some(cap) => Profile {
            frame_rate: level.frame_rate.min(cap.frame_rate),
            bitrate: level.bitrate.min(cap.bitrate),
            ..level
        },
    }
}

/// `fixedProfile(choice, room)`: a fixed level applies with the microphone off too; in rooms
/// with more than eight participants it is limited like an open microphone.
pub fn fixed_profile(level: usize, room: Room) -> Profile {
    limit(LADDER[level.min(LADDER.len() - 1)], room_limit(room, true))
}

/// The profile of level "auto" at its start level (540p) for this room, as
/// `new AutoQuality().profile(room)`.
pub fn profile(room: Room) -> Profile {
    limit(LADDER[DEFAULT_LEVEL], room_limit(room, room.microphone_on))
}

/// Size that fits `width` x `height` into `max` without upscaling, with even dimensions.
pub fn fit(width: u32, height: u32, max: Profile) -> (u32, u32) {
    if width <= max.width && height <= max.height {
        return (width & !1, height & !1);
    }
    let scale = (max.width as f64 / width as f64).min(max.height as f64 / height as f64);
    let w = ((width as f64 * scale).round() as u32).max(2) & !1;
    let h = ((height as f64 * scale).round() as u32).max(2) & !1;
    (w, h)
}

/// `Observation` from quality.ts: one statistics interval.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Observation {
    /// Milliseconds, monotonic.
    pub now: f64,
    /// Average background replacement time per frame; `None` when no frames are composed.
    pub worker_ms: Option<f64>,
    /// Height the camera actually delivers.
    pub camera_height: Option<u32>,
    /// Connected peers.
    pub peers: usize,
    /// Lowest estimated available outgoing bitrate over the connections, in bit/s.
    pub available: Option<f64>,
    /// Highest fraction of lost video packets reported by a receiver, 0..1.
    pub loss: Option<f64>,
    /// The encoder reports that bandwidth or CPU limits the camera picture.
    pub limited: bool,
}

/// Minimum time between two automatic changes.
pub const HOLD_MS: f64 = 10_000.0;
/// Headroom must last this long before stepping up.
pub const RAISE_AFTER_MS: f64 = 20_000.0;
const MAX_UP_HOLD_MS: f64 = 160_000.0;

/// `AutoQuality`: steps down on overload (two bad observations in a row, or one severe),
/// steps up after sustained headroom. Never more often than every 10 s; a step up that has to
/// be taken back soon doubles the wait before the next try.
#[derive(Debug, Clone)]
pub struct AutoQuality {
    pub level: usize,
    last_change: f64,
    last_raise: f64,
    good_since: Option<f64>,
    bad: u32,
    up_hold: f64,
    /// Why the last change happened: "Teilnehmerzahl oder Kamera", "Rechenzeit", "Netzwerk"
    /// or "Reserven" (the browser's wording).
    pub reason: &'static str,
}

impl Default for AutoQuality {
    fn default() -> Self {
        AutoQuality::new(DEFAULT_LEVEL)
    }
}

impl AutoQuality {
    pub fn new(start: usize) -> AutoQuality {
        AutoQuality {
            level: start.min(LADDER.len() - 1),
            last_change: f64::NEG_INFINITY,
            last_raise: f64::NEG_INFINITY,
            good_since: None,
            bad: 0,
            up_hold: HOLD_MS,
            reason: "",
        }
    }

    /// Highest level for the room size and the camera.
    pub fn ceiling(&self, room: Room, camera_height: Option<u32>) -> usize {
        let mut top = if room.participants <= 4 {
            3
        } else if room.participants <= 8 {
            2
        } else {
            1
        };
        if let Some(height) = camera_height.filter(|h| *h > 0) {
            while top > 0 && LADDER[top].height > height {
                top -= 1;
            }
        }
        top
    }

    pub fn profile(&self, room: Room) -> Profile {
        limit(LADDER[self.level], room_limit(room, room.microphone_on))
    }

    /// After a camera start or new connections the encoders ramp up for a while; until then
    /// their limitation reports and a step are not taken into account.
    pub fn settle(&mut self, now: f64) {
        self.last_change = self.last_change.max(now);
        self.good_since = None;
        self.bad = 0;
    }

    /// Applies room and camera limits at once, for example when people join.
    pub fn constrain(&mut self, room: Room, camera_height: Option<u32>, now: f64) -> bool {
        let top = self.ceiling(room, camera_height);
        if self.level <= top {
            return false;
        }
        self.level = top;
        self.last_change = now;
        self.good_since = None;
        self.reason = "Teilnehmerzahl oder Kamera";
        true
    }

    /// Returns true when the level changed.
    pub fn observe(&mut self, o: &Observation, room: Room) -> bool {
        if self.constrain(room, o.camera_height, o.now) {
            return true;
        }
        let current = self.profile(room);
        let interval = 1000.0 / current.frame_rate as f64;
        let loss = o.loss.unwrap_or(0.0);
        let worker_heavy = o.worker_ms.is_some_and(|w| w > 0.6 * interval);
        let overloaded = loss > 0.05
            || o.available.is_some_and(|a| o.peers > 0 && a < 0.8 * current.bitrate as f64)
            || (o.limited && o.now - self.last_change >= RAISE_AFTER_MS)
            || worker_heavy;
        let severe = loss > 0.15 || o.worker_ms.is_some_and(|w| w > interval);
        if o.now - self.last_change > 120_000.0 {
            self.up_hold = HOLD_MS;
        }
        if overloaded {
            self.good_since = None;
            self.bad += 1;
            if (self.bad >= 2 || severe) && self.level > 0 && o.now - self.last_change >= HOLD_MS {
                self.level -= 1;
                if o.now - self.last_raise < 60_000.0 {
                    self.up_hold = MAX_UP_HOLD_MS.min(self.up_hold * 2.0);
                }
                self.last_change = o.now;
                self.bad = 0;
                self.reason = if worker_heavy { "Rechenzeit" } else { "Netzwerk" };
                return true;
            }
            return false;
        }
        self.bad = 0;
        let top = self.ceiling(room, o.camera_height);
        if self.level >= top {
            self.good_since = None;
            return false;
        }
        let next = limit(LADDER[self.level + 1], room_limit(room, room.microphone_on));
        let pixels = (next.width * next.height) as f64 / (current.width * current.height) as f64;
        let headroom = loss < 0.02
            && (o.peers == 0 || o.available.is_none_or(|a| a >= 1.5 * next.bitrate as f64))
            && o.worker_ms.is_none_or(|w| w * pixels.sqrt() < 0.4 * (1000.0 / next.frame_rate as f64));
        if !headroom {
            self.good_since = None;
            return false;
        }
        let good_since = *self.good_since.get_or_insert(o.now);
        if o.now - good_since < RAISE_AFTER_MS || o.now - self.last_change < self.up_hold {
            return false;
        }
        self.level += 1;
        self.last_change = o.now;
        self.last_raise = o.now;
        self.good_since = Some(o.now);
        self.reason = "Reserven";
        true
    }
}

/// The camera's sending quality: the user's choice, "auto" and the room (the parts of
/// camera.ts that choose the profile). The camera height and the background replacement time
/// come from the caller with every call, as camera.ts reads them from the running camera.
#[derive(Debug, Clone, Default)]
pub struct SendQuality {
    choice: ResolutionChoice,
    auto: AutoQuality,
    room: Room,
}

impl SendQuality {
    pub fn new(choice: ResolutionChoice) -> SendQuality {
        SendQuality { choice, ..Default::default() }
    }

    pub fn choice(&self) -> ResolutionChoice {
        self.choice
    }

    pub fn room(&self) -> Room {
        self.room
    }

    /// The ladder level the profile is based on (before room limits).
    pub fn level(&self) -> usize {
        self.choice.level().unwrap_or(self.auto.level)
    }

    /// Why "auto" last changed the level (empty for fixed levels and before the first change).
    pub fn reason(&self) -> &'static str {
        if self.choice == ResolutionChoice::Auto { self.auto.reason } else { "" }
    }

    /// The current sending profile: size, frame rate and bitrate per peer.
    pub fn profile(&self) -> Profile {
        match self.choice.level() {
            None => self.auto.profile(self.room),
            Some(level) => fixed_profile(level, self.room),
        }
    }

    /// What the camera should be opened with: "auto" may go up to the top of the ladder at
    /// any time, so it asks for 1280 x 720 at 20 frames/s like the browser's `getUserMedia`;
    /// a fixed level asks for its own size.
    pub fn capture_request(&self) -> (u32, u32, u32) {
        let top = LADDER[self.choice.level().unwrap_or(LADDER.len() - 1)];
        (top.width, top.height, top.frame_rate)
    }

    fn constrain(&mut self, camera_height: Option<u32>, now: f64) {
        if self.choice == ResolutionChoice::Auto {
            self.auto.constrain(self.room, camera_height, now);
        }
    }

    /// `setResolution(choice)`: returns true when the profile changed.
    pub fn set_choice(&mut self, choice: ResolutionChoice, camera_height: Option<u32>, now: f64) -> bool {
        let before = self.profile();
        self.choice = choice;
        self.constrain(camera_height, now);
        before != self.profile()
    }

    /// `setParticipantCount` and `setMicrophoneOn`: returns true when the profile changed.
    pub fn set_room(&mut self, room: Room, camera_height: Option<u32>, now: f64) -> bool {
        let before = self.profile();
        if room.participants != self.room.participants {
            self.auto.settle(now);
        }
        self.room = room;
        self.constrain(camera_height, now);
        before != self.profile()
    }

    /// A camera (re)start: "auto" never sends more than the camera delivers, and the encoders
    /// ramp up first. Returns true when the profile changed.
    pub fn camera_started(&mut self, camera_height: Option<u32>, now: f64) -> bool {
        let before = self.profile();
        self.auto.settle(now);
        self.constrain(camera_height, now);
        before != self.profile()
    }

    /// The camera reports its real size (the first frame): applies the camera limit.
    pub fn camera_size(&mut self, camera_height: Option<u32>, now: f64) -> bool {
        let before = self.profile();
        self.constrain(camera_height, now);
        before != self.profile()
    }

    /// `observe(network)`: network statistics of the last interval. Only "auto" reacts;
    /// returns true when the profile changed.
    pub fn observe(&mut self, sample: &NetworkSample, camera_height: Option<u32>, worker_ms: Option<f64>, now: f64) -> bool {
        if self.choice != ResolutionChoice::Auto {
            return false;
        }
        let before = self.profile();
        let observation = Observation {
            now,
            worker_ms,
            camera_height,
            peers: sample.peers,
            available: sample.available,
            loss: Some(sample.loss),
            limited: sample.limited,
        };
        self.auto.observe(&observation, self.room);
        before != self.profile()
    }
}

/// The web app's hint below the selector (`resolutionHint` in App.vue).
pub fn resolution_hint(choice: ResolutionChoice, profile: Profile, participants: usize) -> String {
    let now = format!("{} × {}, höchstens {} Bilder/s", profile.width, profile.height, profile.frame_rate);
    if choice == ResolutionChoice::Auto {
        format!("Auto wählt nach Teilnehmerzahl, Verbindung und Rechenzeit, gerade {now}.")
    } else if participants > 8 {
        format!(
            "Mehr als 8 Teilnehmer: gesendet wird höchstens {now}. Jede Verbindung braucht eigene Bandbreite; sie kann knapp werden."
        )
    } else {
        format!("Gilt auch bei ausgeschaltetem Mikrofon: {now}. Jede Verbindung braucht eigene Bandbreite.")
    }
}

/// What mesh.ts `collectStats()` takes from the statistics for "auto", over all peers.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct NetworkSample {
    /// Connected peers.
    pub peers: usize,
    /// Lowest available outgoing bitrate of the nominated, succeeded candidate pairs (bit/s).
    pub available: Option<f64>,
    /// Highest `fractionLost` a receiver reported for the camera, 0..1.
    pub loss: f64,
    /// An outbound camera stream reports `qualityLimitationReason` bandwidth or cpu.
    pub limited: bool,
    /// Diagnostics: which of the two ("cpu" wins), empty without a limitation.
    pub limitation: &'static str,
    /// Diagnostics only (quality.ts does not decide on them): the highest round trip time of
    /// the succeeded pairs in ms, and the highest frame rate and size the camera is encoded at.
    pub round_trip_ms: f64,
    pub frames_per_second: f64,
    pub send_width: u32,
    pub send_height: u32,
}

impl NetworkSample {
    /// Adds the statistics of one more peer connection.
    pub fn merge(&mut self, other: &NetworkSample) {
        self.available = match (self.available, other.available) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        self.loss = self.loss.max(other.loss);
        self.limited |= other.limited;
        if other.limitation == "cpu" || self.limitation.is_empty() {
            self.limitation = other.limitation;
        }
        self.round_trip_ms = self.round_trip_ms.max(other.round_trip_ms);
        self.frames_per_second = self.frames_per_second.max(other.frames_per_second);
        if other.send_width > self.send_width {
            self.send_width = other.send_width;
            self.send_height = other.send_height;
        }
    }
}

/// The statistics of one peer connection as mesh.ts reads them: the camera's media source
/// (by track id), its outbound-rtp streams and the receivers' remote-inbound-rtp reports for
/// them, and the candidate pairs. `peers` is left at 0 for the caller.
pub fn network_sample(stats: &[RtcStats], camera_track: &str) -> NetworkSample {
    let mut sample = NetworkSample::default();
    let sources: Vec<&str> = stats
        .iter()
        .filter_map(|s| match s {
            RtcStats::MediaSource(m) if m.source.kind == "video" && m.source.track_identifier == camera_track => {
                Some(m.rtc.id.as_str())
            }
            _ => None,
        })
        .collect();
    let mut outbound: Vec<&str> = Vec::new();
    for s in stats {
        match s {
            RtcStats::CandidatePair(p) if p.candidate_pair.state == Some(IceCandidatePairState::Succeeded) => {
                let pair = &p.candidate_pair;
                sample.round_trip_ms = sample.round_trip_ms.max(pair.current_round_trip_time * 1000.0);
                if pair.nominated && pair.available_outgoing_bitrate > 0.0 {
                    let a = pair.available_outgoing_bitrate;
                    sample.available = Some(sample.available.map_or(a, |b: f64| b.min(a)));
                }
            }
            RtcStats::OutboundRtp(o) if sources.contains(&o.outbound.media_source_id.as_str()) => {
                outbound.push(o.rtc.id.as_str());
                if o.outbound.frame_width > sample.send_width {
                    sample.send_width = o.outbound.frame_width;
                    sample.send_height = o.outbound.frame_height;
                }
                sample.frames_per_second = sample.frames_per_second.max(o.outbound.frames_per_second);
                match o.outbound.quality_limitation_reason {
                    QualityLimitationReason::Cpu => sample.limitation = "cpu",
                    QualityLimitationReason::Bandwidth if sample.limitation.is_empty() => sample.limitation = "bandwidth",
                    _ => {}
                }
                sample.limited |= !sample.limitation.is_empty();
            }
            _ => {}
        }
    }
    for s in stats {
        if let RtcStats::RemoteInboundRtp(r) = s {
            if outbound.contains(&r.remote_inbound.local_id.as_str()) {
                sample.loss = sample.loss.max(r.remote_inbound.fraction_lost);
            }
        }
    }
    sample
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room(participants: usize, open_microphones: usize, microphone_on: bool) -> Room {
        Room { participants, open_microphones, microphone_on }
    }

    /// A healthy interval with plenty of bandwidth.
    fn good(now: f64) -> Observation {
        Observation { now, peers: 1, available: Some(5_000_000.0), loss: Some(0.0), ..Default::default() }
    }

    #[test]
    fn small_rooms_start_at_540p() {
        assert_eq!(profile(room(2, 1, true)), LADDER[2]);
        assert_eq!(profile(room(8, 0, false)), LADDER[2]);
        assert_eq!(SendQuality::default().profile(), LADDER[2]);
    }

    #[test]
    fn large_rooms_are_limited_like_the_browser() {
        // 9-16 participants: 640x360@12 with the microphone on, 320x180@5 without.
        assert_eq!(profile(room(9, 1, true)), Profile { width: 640, height: 360, frame_rate: 12, bitrate: 500_000 });
        assert_eq!(profile(room(9, 1, false)), Profile { width: 320, height: 180, frame_rate: 5, bitrate: 100_000 });
        assert_eq!(profile(room(20, 6, true)).frame_rate, 6);
        assert_eq!(profile(room(30, 13, false)), Profile { width: 320, height: 180, frame_rate: 2, bitrate: 40_000 });
    }

    #[test]
    fn fit_keeps_aspect_and_never_upscales() {
        assert_eq!(fit(1920, 1080, LADDER[2]), (960, 540));
        assert_eq!(fit(640, 480, LADDER[2]), (640, 480));
        assert_eq!(fit(1280, 960, LADDER[2]), (720, 540));
        assert_eq!(fit(641, 361, LADDER[3]), (640, 360));
    }

    #[test]
    fn choices_use_the_web_values_and_labels() {
        for choice in ResolutionChoice::ALL {
            assert_eq!(ResolutionChoice::parse(choice.as_str()), Some(choice));
        }
        assert_eq!(ResolutionChoice::parse("1080p"), None);
        assert_eq!(ResolutionChoice::default(), ResolutionChoice::Auto);
        assert_eq!(ResolutionChoice::Auto.label(), "Auto (empfohlen)");
        assert_eq!(ResolutionChoice::P720.label(), "720p (1280 × 720)");
    }

    #[test]
    fn manual_levels_ignore_the_network_but_keep_room_limits() {
        let mut q = SendQuality::new(ResolutionChoice::P720);
        assert_eq!(q.profile(), LADDER[3]);
        assert_eq!(q.capture_request(), (1280, 720, 20));
        // Heavy loss does not move a fixed level.
        let bad = NetworkSample { peers: 1, loss: 0.5, limited: true, available: Some(10_000.0), ..Default::default() };
        for i in 0..10 {
            assert!(!q.observe(&bad, Some(720), None, 100_000.0 * i as f64));
        }
        assert_eq!(q.profile(), LADDER[3]);
        // Nor does a camera that delivers less: the pipeline just never upscales.
        assert!(!q.camera_size(Some(480), 0.0));
        // With more than eight participants a fixed level is limited like an open microphone,
        // also with the microphone off.
        assert!(q.set_room(room(9, 0, false), Some(720), 0.0));
        assert_eq!(q.profile(), Profile { width: 640, height: 360, frame_rate: 12, bitrate: 500_000 });
        // At the limit's width the large-room profile applies unchanged (`limit` in quality.ts).
        q.set_choice(ResolutionChoice::P360, Some(720), 0.0);
        assert_eq!(q.profile(), Profile { width: 640, height: 360, frame_rate: 12, bitrate: 500_000 });
        assert_eq!(q.capture_request(), (640, 360, 15));
        assert_eq!(SendQuality::new(ResolutionChoice::Auto).capture_request(), (1280, 720, 20));
    }

    #[test]
    fn auto_steps_down_on_bandwidth_after_two_bad_intervals() {
        let mut a = AutoQuality::default();
        let r = room(2, 1, true);
        let low = |now| Observation { available: Some(300_000.0), ..good(now) };
        // 300 kbit/s < 0.8 x 500 kbit/s: one bad interval is not enough.
        assert!(!a.observe(&low(10_000.0), r));
        assert!(a.observe(&low(15_000.0), r));
        assert_eq!(a.level, 1);
        assert_eq!(a.reason, "Netzwerk");
        // Not again within the hold time of 10 s, even with two more bad intervals.
        let worse = |now| Observation { available: Some(100_000.0), ..good(now) };
        assert!(!a.observe(&worse(20_000.0), r));
        assert!(!a.observe(&worse(24_000.0), r));
        assert!(a.observe(&worse(25_000.0), r));
        assert_eq!(a.level, 0);
        // Never below the lowest level.
        for i in 0..5 {
            assert!(!a.observe(&worse(40_000.0 + 10_000.0 * i as f64), r));
        }
        assert_eq!(a.level, 0);
    }

    #[test]
    fn auto_steps_down_at_once_on_severe_loss() {
        let mut a = AutoQuality::default();
        let r = room(2, 1, true);
        assert!(a.observe(&Observation { loss: Some(0.2), ..good(30_000.0) }, r));
        assert_eq!(a.level, 1);
        // Moderate loss needs two intervals.
        assert!(!a.observe(&Observation { loss: Some(0.08), ..good(45_000.0) }, r));
        assert!(a.observe(&Observation { loss: Some(0.08), ..good(50_000.0) }, r));
        assert_eq!(a.level, 0);
    }

    #[test]
    fn auto_steps_down_on_cpu_or_bandwidth_limitation_only_after_ramp_up() {
        let mut a = AutoQuality::default();
        let r = room(2, 1, true);
        a.settle(0.0);
        let limited = |now| Observation { limited: true, ..good(now) };
        // The encoder ramps up after the camera start: limitation reports are ignored for 20 s.
        assert!(!a.observe(&limited(5_000.0), r));
        assert!(!a.observe(&limited(10_000.0), r));
        assert!(!a.observe(&limited(15_000.0), r));
        assert_eq!(a.level, 2);
        assert!(!a.observe(&limited(20_000.0), r));
        assert!(a.observe(&limited(25_000.0), r));
        assert_eq!(a.level, 1);
    }

    #[test]
    fn auto_steps_down_when_background_replacement_is_too_slow() {
        let mut a = AutoQuality::default();
        let r = room(2, 1, true);
        // 540p at 15 frames/s: 66.7 ms per frame; more than one interval is severe.
        assert!(a.observe(&Observation { worker_ms: Some(70.0), ..good(1_000.0) }, r));
        assert_eq!(a.level, 1);
        assert_eq!(a.reason, "Rechenzeit");
    }

    #[test]
    fn auto_steps_up_after_sustained_headroom_and_backs_off_after_a_failed_try() {
        let mut a = AutoQuality::new(1);
        let r = room(2, 1, true);
        // Headroom for 720p? 540p needs 1.5 x 500 kbit/s available.
        assert!(!a.observe(&Observation { available: Some(700_000.0), ..good(0.0) }, r));
        assert!(!a.observe(&good(5_000.0), r));
        assert!(!a.observe(&good(10_000.0), r));
        assert!(!a.observe(&good(20_000.0), r));
        // 20 s of headroom since 5 s.
        assert!(a.observe(&good(25_000.0), r));
        assert_eq!((a.level, a.reason), (2, "Reserven"));
        // A loss right after the raise takes it back and doubles the wait.
        assert!(a.observe(&Observation { loss: Some(0.2), ..good(35_000.0) }, r));
        assert_eq!(a.level, 1);
        // 20 s of headroom (35+5 .. 60) is not enough any more: the hold is now 20 s after the
        // last change, so the next step up comes at 60 s at the earliest and needs 20 s good.
        assert!(!a.observe(&good(40_000.0), r));
        assert!(!a.observe(&good(55_000.0), r));
        assert!(a.observe(&good(60_000.0), r));
        assert_eq!(a.level, 2);
        // Up to the top for small rooms, never above.
        assert!(!a.observe(&good(70_000.0), r));
        assert!(a.observe(&good(85_000.0), r));
        assert_eq!(a.level, 3);
        assert!(!a.observe(&good(200_000.0), r));
        assert_eq!(a.level, 3);
    }

    #[test]
    fn auto_respects_room_size_and_camera_height() {
        let mut q = SendQuality::new(ResolutionChoice::Auto);
        // A camera that delivers 360 lines limits "auto" to 360p at once.
        assert!(q.camera_started(Some(360), 0.0));
        assert_eq!(q.profile(), LADDER[1]);
        assert_eq!(q.reason(), "Teilnehmerzahl oder Kamera");
        // A 720p camera with plenty of bandwidth: up step by step, but with 5-8 people only
        // to 540p.
        let mut q = SendQuality::new(ResolutionChoice::Auto);
        q.set_room(room(6, 2, true), Some(720), 0.0);
        let sample = NetworkSample { peers: 5, available: Some(5_000_000.0), ..Default::default() };
        for i in 1..20 {
            q.observe(&sample, Some(720), None, 5_000.0 * i as f64);
        }
        assert_eq!(q.level(), 2);
        // More than eight: 360p at most, and the large-room limit on top.
        assert!(q.set_room(room(10, 3, true), Some(720), 100_000.0));
        assert_eq!(q.profile(), Profile { width: 640, height: 360, frame_rate: 12, bitrate: 500_000 });
        assert!(q.set_room(room(10, 3, false), Some(720), 100_000.0));
        assert_eq!(q.profile(), Profile { width: 320, height: 180, frame_rate: 5, bitrate: 100_000 });
        // Back to a small room: the level stays until there is headroom again.
        q.set_room(room(2, 1, true), Some(720), 110_000.0);
        assert_eq!(q.level(), 1);
    }

    #[test]
    fn a_new_participant_restarts_the_ramp_up() {
        let mut q = SendQuality::new(ResolutionChoice::Auto);
        q.set_room(room(2, 1, true), Some(720), 0.0);
        let bad = NetworkSample { peers: 1, available: Some(100_000.0), ..Default::default() };
        assert!(!q.observe(&bad, Some(720), None, 10_000.0));
        // Someone joins at 12 s: the encoders ramp up again; the next step at 22 s earliest.
        q.set_room(room(3, 1, true), Some(720), 12_000.0);
        assert!(!q.observe(&bad, Some(720), None, 15_000.0));
        assert!(!q.observe(&bad, Some(720), None, 20_000.0));
        assert!(q.observe(&bad, Some(720), None, 22_000.0));
        assert_eq!(q.level(), 1);
    }

    #[test]
    fn hints_match_the_web_app() {
        let p = LADDER[2];
        assert_eq!(
            resolution_hint(ResolutionChoice::Auto, p, 2),
            "Auto wählt nach Teilnehmerzahl, Verbindung und Rechenzeit, gerade 960 × 540, höchstens 15 Bilder/s."
        );
        assert!(resolution_hint(ResolutionChoice::P540, p, 9).starts_with("Mehr als 8 Teilnehmer: gesendet wird höchstens 960 × 540"));
        assert!(resolution_hint(ResolutionChoice::P540, p, 3).starts_with("Gilt auch bei ausgeschaltetem Mikrofon: 960 × 540"));
    }

    #[test]
    fn statistics_are_read_like_mesh_ts() {
        let stats: Vec<RtcStats> = serde_json::from_value(serde_json::json!([
            { "type": "media-source", "id": "S1", "timestamp": 0, "kind": "video", "trackIdentifier": "cam" },
            { "type": "media-source", "id": "S2", "timestamp": 0, "kind": "video", "trackIdentifier": "screen" },
            { "type": "outbound-rtp", "id": "O1", "timestamp": 0, "kind": "video", "mediaSourceId": "S1",
              "frameWidth": 960, "frameHeight": 540, "framesPerSecond": 15.0, "qualityLimitationReason": "bandwidth" },
            { "type": "outbound-rtp", "id": "O2", "timestamp": 0, "kind": "video", "mediaSourceId": "S2",
              "frameWidth": 1920, "frameHeight": 1080, "qualityLimitationReason": "cpu" },
            { "type": "remote-inbound-rtp", "id": "R1", "timestamp": 0, "kind": "video", "localId": "O1", "fractionLost": 0.03, "roundTripTime": 0.02 },
            { "type": "remote-inbound-rtp", "id": "R2", "timestamp": 0, "kind": "video", "localId": "O2", "fractionLost": 0.5 },
            { "type": "candidate-pair", "id": "P1", "timestamp": 0, "state": "succeeded", "nominated": true,
              "availableOutgoingBitrate": 1200000.0, "currentRoundTripTime": 0.004 },
            { "type": "candidate-pair", "id": "P2", "timestamp": 0, "state": "succeeded", "nominated": false,
              "availableOutgoingBitrate": 10.0 }
        ]))
        .unwrap();
        let s = network_sample(&stats, "cam");
        assert_eq!(s.available, Some(1_200_000.0));
        assert_eq!(s.loss, 0.03, "only the camera's receivers count");
        assert!(s.limited);
        assert_eq!((s.send_width, s.send_height), (960, 540));
        assert!((s.round_trip_ms - 4.0).abs() < 1e-9);
        // The screen's limitation alone does not count.
        assert!(!network_sample(&stats[1..2].iter().chain(&stats[3..4]).cloned().collect::<Vec<_>>(), "cam").limited);
        let mut all = NetworkSample { available: Some(2_000_000.0), loss: 0.1, ..Default::default() };
        all.merge(&s);
        assert_eq!((all.available, all.loss, all.limited), (Some(1_200_000.0), 0.1, true));
    }
}

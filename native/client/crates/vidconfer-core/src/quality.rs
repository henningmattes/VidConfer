//! Sending profile of the camera, ported from apps/web/src/media/quality.ts.
//!
//! The native client uses the fixed 540p level of the browser's ladder (no "auto" steps in
//! this milestone) together with the same large-room limits, so in rooms with more than
//! eight participants it sends no more than a browser does.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Profile {
    pub width: u32,
    pub height: u32,
    pub frame_rate: u32,
    /// Upper limit per receiving peer in bit/s.
    pub bitrate: u64,
}

/// `LADDER` from quality.ts.
pub const LADDER: [Profile; 4] = [
    Profile { width: 320, height: 180, frame_rate: 8, bitrate: 100_000 },
    Profile { width: 640, height: 360, frame_rate: 15, bitrate: 300_000 },
    Profile { width: 960, height: 540, frame_rate: 15, bitrate: 500_000 },
    Profile { width: 1280, height: 720, frame_rate: 20, bitrate: 800_000 },
];

/// Level the native client sends at (540p), before room limits.
pub const DEFAULT_LEVEL: usize = 2;

/// Screen shares from other participants are limited by the sender; audio has a fixed budget.
pub const AUDIO_BITRATE: u64 = 40_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Room {
    pub participants: usize,
    pub open_microphones: usize,
    pub microphone_on: bool,
}

/// `roomLimit(room, microphoneOn)`.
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

/// `limit(level, cap)`.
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

/// The profile for this room: the fixed level limited like `AutoQuality.profile(room)`.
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

#[cfg(test)]
mod tests {
    use super::*;

    fn room(participants: usize, open_microphones: usize, microphone_on: bool) -> Room {
        Room { participants, open_microphones, microphone_on }
    }

    #[test]
    fn small_rooms_send_540p() {
        assert_eq!(profile(room(2, 1, true)), LADDER[2]);
        assert_eq!(profile(room(8, 0, false)), LADDER[2]);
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
}

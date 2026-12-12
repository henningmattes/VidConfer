//! Screen and window shares of this device: `share()` and `stopShare()` of
//! apps/web/src/media/local.ts. Each share has its own video source (screencast mode), track
//! and MediaStream id, is announced as `{ kind: 'screen', label, muted: false }` and leaves
//! `infos()`/`tracks()` when it stops, so the session's `sync_peer` adds and removes it and
//! renegotiates. Capture runs in [`crate::screen`].

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use libwebrtc::peer_connection_factory::native::PeerConnectionFactoryExt;
use libwebrtc::prelude::*;
use libwebrtc::video_source::native::NativeVideoSource;
use vidconfer_protocol::{StreamInfo, StreamKind};

use super::{LocalMedia, now_us};
use crate::screen::{self, DEFAULT_LABEL, MAX_SHARES, SCREEN_FPS, ScreenCapture, ShareSource, TOO_MANY_SHARES};
use crate::video::{VideoSlot, YuvFrame};

/// One own share as the interface shows it.
#[derive(Clone)]
pub struct LocalShare {
    /// The MediaStream id (also the id for `stop_share`).
    pub id: String,
    pub label: String,
    /// The picture as sent (self view).
    pub preview: Arc<VideoSlot>,
    pub frames_sent: Arc<AtomicU64>,
}

struct Share {
    info: LocalShare,
    track: RtcVideoTrack,
    /// Dropped (and the capture thread joined) outside the list lock.
    capture: Option<ScreenCapture>,
}

#[derive(Default)]
pub(crate) struct Shares {
    list: Mutex<Vec<Share>>,
    /// Why the last share ended by itself, for a notice in the interface.
    notice: Mutex<Option<String>>,
}

impl LocalMedia {
    /// Starts sharing `source`. Returns the new stream id, or the browser's error text when
    /// two shares are running already. A capture that fails later ends the share and leaves a
    /// notice ([`LocalMedia::take_share_notice`]).
    pub fn start_share(self: &Arc<Self>, source: &ShareSource) -> Result<String, String> {
        let _runtime = self.runtime.enter();
        let mut list = self.shares.list.lock().unwrap();
        if list.len() >= MAX_SHARES {
            return Err(TOO_MANY_SHARES.into());
        }
        let label = match screen::clean_label(&source.label) {
            l if l.is_empty() => DEFAULT_LABEL.to_owned(),
            l => l,
        };
        let id = uuid::Uuid::new_v4().to_string();
        let (w, h) = screen::SCREEN_MAX;
        let video = NativeVideoSource::new(VideoResolution { width: w, height: h }, true);
        let track = self.factory.create_video_track(&uuid::Uuid::new_v4().to_string(), video.clone());
        let info = LocalShare { id: id.clone(), label, preview: VideoSlot::new(), frames_sent: Arc::new(AtomicU64::new(0)) };
        let (preview, frames, repaint) = (info.preview.clone(), info.frames_sent.clone(), self.repaint.clone());
        let weak = Arc::downgrade(self);
        let ended = id.clone();
        let capture = ScreenCapture::start(
            source.target.clone(),
            SCREEN_FPS,
            Box::new(move |buffer| {
                let shown = YuvFrame::from_i420(&buffer);
                let frame = VideoFrame {
                    rotation: VideoRotation::VideoRotation0,
                    timestamp_us: now_us(),
                    frame_metadata: None,
                    buffer,
                };
                video.capture_frame(&frame);
                frames.fetch_add(1, Ordering::Relaxed);
                preview.publish(shown);
                repaint();
            }),
            Box::new(move |reason| {
                if let Some(media) = weak.upgrade() {
                    media.share_ended(&ended, reason);
                }
            }),
        );
        list.push(Share { info, track, capture: Some(capture) });
        drop(list);
        self.changed();
        Ok(id)
    }

    /// `stopShare(id)`.
    pub fn stop_share(&self, id: &str) {
        let removed = {
            let mut list = self.shares.list.lock().unwrap();
            list.iter().position(|s| s.info.id == id).map(|i| list.remove(i))
        };
        if let Some(mut share) = removed {
            share.track.set_enabled(false);
            share.capture.take();
            self.changed();
        }
    }

    pub fn stop_all_shares(&self) {
        let all: Vec<Share> = std::mem::take(&mut *self.shares.list.lock().unwrap());
        let any = !all.is_empty();
        for mut share in all {
            share.track.set_enabled(false);
            share.capture.take();
        }
        if any {
            self.changed();
        }
    }

    /// The capture ended by itself (window closed, monitor gone, capture failed).
    fn share_ended(&self, id: &str, reason: String) {
        let removed = {
            let mut list = self.shares.list.lock().unwrap();
            list.iter().position(|s| s.info.id == id).map(|i| list.remove(i))
        };
        if let Some(mut share) = removed {
            share.track.set_enabled(false);
            // Called on the capture thread: dropping the handle there does not join.
            share.capture.take();
            *self.shares.notice.lock().unwrap() = Some(format!("Freigabe „{}“ beendet: {reason}", share.info.label));
            self.changed();
        }
    }

    pub fn local_shares(&self) -> Vec<LocalShare> {
        self.shares.list.lock().unwrap().iter().map(|s| s.info.clone()).collect()
    }

    /// Why a share ended by itself since the last call.
    pub fn take_share_notice(&self) -> Option<String> {
        self.shares.notice.lock().unwrap().take()
    }

    /// Track ids of the shares, for the sending limits (`quality()` in mesh.ts).
    pub fn screen_track_ids(&self) -> Vec<String> {
        self.shares.list.lock().unwrap().iter().map(|s| s.track.id()).collect()
    }

    pub(super) fn share_infos(&self) -> Vec<StreamInfo> {
        let list = self.shares.list.lock().unwrap();
        list.iter()
            .map(|s| StreamInfo { id: s.info.id.clone(), kind: StreamKind::Screen, label: s.info.label.clone(), muted: false })
            .collect()
    }

    pub(super) fn share_tracks(&self) -> Vec<(MediaStreamTrack, String)> {
        let list = self.shares.list.lock().unwrap();
        list.iter().map(|s| (MediaStreamTrack::Video(s.track.clone()), s.info.id.clone())).collect()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::media::MediaOptions;
    use crate::screen::synthetic_source;

    #[test]
    fn shares_are_announced_sent_and_limited_to_two() {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let media = LocalMedia::new(
            PeerConnectionFactory::default(),
            MediaOptions { synthetic: true, ..Default::default() },
            runtime.handle().clone(),
            Arc::new(|| {}),
            Arc::new(|| Box::new(super::super::PassThrough)),
        );
        let mut changes = media.subscribe();
        assert_eq!(media.infos().len(), 1);
        let first = media.start_share(&synthetic_source()).unwrap();
        let mut window = synthetic_source();
        window.label = "  Präsentation \u{202e}– Folie 3 ".into();
        let second = media.start_share(&window).unwrap();
        assert!(changes.has_changed().unwrap());
        changes.mark_unchanged();
        assert_eq!(media.start_share(&synthetic_source()).unwrap_err(), TOO_MANY_SHARES);
        assert!(!changes.has_changed().unwrap());

        let infos = media.infos();
        let screens: Vec<&StreamInfo> = infos.iter().filter(|i| i.kind == StreamKind::Screen).collect();
        assert_eq!(screens.len(), 2);
        assert_eq!(screens[0].id, first);
        assert_eq!(screens[0].label, "Testbildschirm");
        assert_eq!(screens[1].label, "Präsentation – Folie 3");
        assert!(screens.iter().all(|s| !s.muted));
        let tracks = media.tracks();
        assert_eq!(tracks.len(), 3);
        assert!(tracks.iter().any(|(_, stream)| *stream == second));
        assert_eq!(media.screen_track_ids().len(), 2);
        assert!(!media.screen_track_ids().contains(&media.camera_track_id()));

        std::thread::sleep(Duration::from_millis(500));
        let shares = media.local_shares();
        assert!(shares[0].frames_sent.load(Ordering::Relaxed) >= 3);
        assert_eq!(shares[0].preview.width.load(Ordering::Relaxed), 1280);

        media.stop_share(&first);
        assert!(changes.has_changed().unwrap());
        assert_eq!(media.infos().iter().filter(|i| i.kind == StreamKind::Screen).count(), 1);
        assert_eq!(media.tracks().len(), 2);
        // A third share is possible again.
        media.start_share(&synthetic_source()).unwrap();
        media.stop_all_shares();
        assert!(media.local_shares().is_empty());
        assert_eq!(media.tracks().len(), 1);
        assert!(media.take_share_notice().is_none());
    }
}

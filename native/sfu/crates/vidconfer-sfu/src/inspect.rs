//! Test-only inspection of what the SFU can see in the frames it forwards (`--inspect`).
//!
//! The SFU has no media key. It can only read the deliberately public parts of a frame:
//! the VP8 cleartext prefix (frame tag, and on keyframes start code and size) and the
//! SFrame header (KID, CTR). Everything after that should be AES-GCM ciphertext. The
//! inspector records, per incoming stream, whether a well-formed SFrame header follows the
//! prefix, whether (KID, CTR) pairs ever repeat, a byte histogram of the remainder and a few
//! raw frame samples. The Playwright tests decrypt those samples outside the SFU with the
//! test key (independent `sframe` crate) to prove that the SFU only ever held ciphertext.

use std::collections::{BTreeMap, HashSet};

use serde_json::{Value, json};
use str0m::media::{MediaData, MediaKind};

/// Number of VP8 bytes left in clear text, as in the WebRTC encoded-transform samples:
/// 10 bytes on keyframes (3 byte frame tag, 3 byte start code, 4 byte size) and the 3 byte
/// frame tag on delta frames. Audio (Opus) is encrypted completely.
pub fn cleartext_prefix_len(kind: MediaKind, frame: &[u8]) -> usize {
    match kind {
        MediaKind::Audio => 0,
        MediaKind::Video => {
            let want = if is_vp8_keyframe(frame) { 10 } else { 3 };
            want.min(frame.len())
        }
    }
}

/// VP8 frame tag, bit 0 of the first byte: 0 = keyframe (RFC 6386 section 9.1).
pub fn is_vp8_keyframe(frame: &[u8]) -> bool {
    frame.first().is_some_and(|b| b & 0x01 == 0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SframeHeader {
    pub kid: u64,
    pub ctr: u64,
    pub len: usize,
}

/// Parses an RFC 9605 section 4.3 SFrame header: `|X| K |Y| C |` followed by KID and CTR.
pub fn parse_sframe_header(b: &[u8]) -> Option<SframeHeader> {
    let config = *b.first()?;
    let x = config & 0x80 != 0;
    let k = (config >> 4) & 0x07;
    let y = config & 0x08 != 0;
    let c = config & 0x07;
    let mut pos = 1;
    let mut field = |extended: bool, v: u8| -> Option<u64> {
        if !extended {
            return Some(u64::from(v));
        }
        let n = usize::from(v) + 1;
        let bytes = b.get(pos..pos + n)?;
        pos += n;
        Some(bytes.iter().fold(0u64, |acc, &x| (acc << 8) | u64::from(x)))
    };
    let kid = field(x, k)?;
    let ctr = field(y, c)?;
    Some(SframeHeader { kid, ctr, len: pos })
}

/// Shannon entropy in bits per byte of a byte histogram.
pub fn entropy(hist: &[u64; 256]) -> f64 {
    let total: u64 = hist.iter().sum();
    if total == 0 {
        return 0.0;
    }
    let total = total as f64;
    hist.iter()
        .filter(|&&n| n > 0)
        .map(|&n| {
            let p = n as f64 / total;
            -p * p.log2()
        })
        .sum()
}

/// Pearson chi-square statistic against a uniform byte distribution (255 degrees of
/// freedom: about 255 +- 23 for random data, far higher for structured data).
pub fn chi_square(hist: &[u64; 256]) -> f64 {
    let total: u64 = hist.iter().sum();
    if total == 0 {
        return 0.0;
    }
    let expected = total as f64 / 256.0;
    hist.iter()
        .map(|&n| {
            let d = n as f64 - expected;
            d * d / expected
        })
        .sum()
}

const MAX_KEY_SAMPLES: usize = 4;
const MAX_DELTA_SAMPLES: usize = 24;
const MAX_SEEN_PER_PUBLISHER: usize = 400_000;

struct TrackInspect {
    publisher: String,
    mid: String,
    rid: Option<String>,
    kind: &'static str,
    frames: u64,
    keyframes: u64,
    bytes: u64,
    sframe_ok: u64,
    sframe_bad: u64,
    kids: BTreeMap<u64, u64>,
    min_ctr: Option<u64>,
    max_ctr: Option<u64>,
    hist: Box<[u64; 256]>,
    body_bytes: u64,
    key_samples: Vec<Value>,
    delta_samples: Vec<Value>,
}

#[derive(Default)]
struct PublisherSeen {
    seen: HashSet<(u64, u64)>,
    duplicates: u64,
    unchecked: u64,
}

#[derive(Default)]
pub struct Inspector {
    tracks: BTreeMap<String, TrackInspect>,
    publishers: BTreeMap<String, PublisherSeen>,
}

fn hex(b: &[u8]) -> String {
    const H: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(b.len() * 2);
    for &x in b {
        s.push(H[usize::from(x >> 4)] as char);
        s.push(H[usize::from(x & 15)] as char);
    }
    s
}

impl Inspector {
    /// `publisher` is the publishing peer's id (UUID string).
    pub fn observe(&mut self, publisher: &str, kind: MediaKind, data: &MediaData) {
        let frame: &[u8] = &data.data;
        let rid = data.rid.map(|r| r.to_string());
        let key = format!("{publisher}/{}/{}", data.mid, rid.as_deref().unwrap_or("-"));
        let t = self.tracks.entry(key).or_insert_with(|| TrackInspect {
            publisher: publisher.to_string(),
            mid: data.mid.to_string(),
            rid: rid.clone(),
            kind: if kind == MediaKind::Audio {
                "audio"
            } else {
                "video"
            },
            frames: 0,
            keyframes: 0,
            bytes: 0,
            sframe_ok: 0,
            sframe_bad: 0,
            kids: BTreeMap::new(),
            min_ctr: None,
            max_ctr: None,
            hist: Box::new([0; 256]),
            body_bytes: 0,
            key_samples: vec![],
            delta_samples: vec![],
        });

        let keyframe = kind == MediaKind::Video && is_vp8_keyframe(frame);
        let prefix = cleartext_prefix_len(kind, frame);
        t.frames += 1;
        t.bytes += frame.len() as u64;
        if keyframe {
            t.keyframes += 1;
        }

        let header = parse_sframe_header(&frame[prefix..]);
        // A valid SFrame frame needs at least the 16 byte GCM tag after the header.
        let header = header.filter(|h| frame.len() >= prefix + h.len + 16);
        let body_start = match header {
            Some(h) => {
                t.sframe_ok += 1;
                *t.kids.entry(h.kid).or_default() += 1;
                t.min_ctr = Some(t.min_ctr.map_or(h.ctr, |m| m.min(h.ctr)));
                t.max_ctr = Some(t.max_ctr.map_or(h.ctr, |m| m.max(h.ctr)));
                let p = self.publishers.entry(publisher.to_string()).or_default();
                if p.seen.len() < MAX_SEEN_PER_PUBLISHER {
                    if !p.seen.insert((h.kid, h.ctr)) {
                        p.duplicates += 1;
                    }
                } else {
                    p.unchecked += 1;
                }
                prefix + h.len
            }
            None => {
                t.sframe_bad += 1;
                prefix
            }
        };
        for &b in &frame[body_start..] {
            t.hist[usize::from(b)] += 1;
        }
        t.body_bytes += (frame.len() - body_start) as u64;

        let samples = if keyframe {
            (&mut t.key_samples, MAX_KEY_SAMPLES)
        } else {
            (&mut t.delta_samples, MAX_DELTA_SAMPLES)
        };
        if samples.0.len() < samples.1 {
            samples.0.push(json!({
                "keyframe": keyframe,
                "prefixLen": prefix,
                "kid": header.map(|h| h.kid),
                "ctr": header.map(|h| h.ctr),
                "len": frame.len(),
                "hex": hex(frame),
            }));
        }
    }

    pub fn report(&self) -> Value {
        let tracks: Vec<Value> = self
            .tracks
            .values()
            .map(|t| {
                json!({
                    "publisher": t.publisher,
                    "mid": t.mid,
                    "rid": t.rid,
                    "kind": t.kind,
                    "frames": t.frames,
                    "keyframes": t.keyframes,
                    "bytes": t.bytes,
                    "sframeHeaderOk": t.sframe_ok,
                    "sframeHeaderBad": t.sframe_bad,
                    "kids": t.kids.keys().collect::<Vec<_>>(),
                    "minCtr": t.min_ctr,
                    "maxCtr": t.max_ctr,
                    "bodyBytes": t.body_bytes,
                    "bodyEntropyBitsPerByte": entropy(&t.hist),
                    "bodyChiSquare": chi_square(&t.hist),
                    "samples": t.key_samples.iter().chain(t.delta_samples.iter()).collect::<Vec<_>>(),
                })
            })
            .collect();
        let publishers: Vec<Value> = self
            .publishers
            .iter()
            .map(|(id, p)| {
                json!({
                    "publisher": id,
                    "distinctKidCtr": p.seen.len(),
                    "duplicateKidCtr": p.duplicates,
                    "unchecked": p.unchecked,
                })
            })
            .collect();
        json!({ "tracks": tracks, "publishers": publishers })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_short_and_extended_headers() {
        // KID 3, CTR 5 fit into the config byte.
        assert_eq!(
            parse_sframe_header(&[0x35]),
            Some(SframeHeader {
                kid: 3,
                ctr: 5,
                len: 1
            })
        );
        // X=1, KLEN=2 (K=1), KID=0x0102; Y=1, CLEN=1 (C=0), CTR=0x0a.
        assert_eq!(
            parse_sframe_header(&[0x98, 0x01, 0x02, 0x0a]),
            Some(SframeHeader {
                kid: 0x0102,
                ctr: 0x0a,
                len: 4
            })
        );
        // Truncated extended field.
        assert_eq!(parse_sframe_header(&[0x98, 0x01]), None);
        assert_eq!(parse_sframe_header(&[]), None);
    }

    #[test]
    fn prefix_follows_vp8_frame_tag() {
        let key = [
            0x50u8, 0x2c, 0x00, 0x9d, 0x01, 0x2a, 0x80, 0x02, 0x68, 0x01, 0xff, 0xff,
        ];
        let delta = [0x31u8, 0x0a, 0x00, 0xff, 0xff];
        assert_eq!(cleartext_prefix_len(MediaKind::Video, &key), 10);
        assert_eq!(cleartext_prefix_len(MediaKind::Video, &delta), 3);
        assert_eq!(cleartext_prefix_len(MediaKind::Audio, &key), 0);
        assert_eq!(cleartext_prefix_len(MediaKind::Video, &[0x00]), 1);
    }

    #[test]
    fn entropy_and_chi_square_separate_uniform_from_constant() {
        let mut uniform = [0u64; 256];
        uniform.iter_mut().for_each(|n| *n = 100);
        let mut constant = [0u64; 256];
        constant[7] = 25_600;
        assert!((entropy(&uniform) - 8.0).abs() < 1e-9);
        assert_eq!(entropy(&constant), 0.0);
        assert!(chi_square(&uniform) < 1e-9);
        assert!(chi_square(&constant) > 1e6);
    }
}

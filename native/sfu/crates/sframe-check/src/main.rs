//! Test tool built on the independent `sframe` crate (RFC 9605 reference implementation in
//! Rust). It is NOT part of the SFU and is never given to it.
//!
//! * `sframe-check vectors`  prints interop vectors (AES_128_GCM_SHA256_128) for the
//!   browser implementation in `web/sframe.js` to reproduce byte for byte.
//! * `sframe-check decrypt`  reads `{ keyHex, frames: [{ hex, metaLen }] }` from stdin and
//!   decrypts every frame (e.g. frames sampled by the SFU's `/debug/inspect`), printing
//!   `{ results: [{ ok, kid, ctr, sha256, plainLen, error }] }` where `sha256` covers
//!   `metadata || plaintext`, i.e. the frame the sending encoder produced.

use std::io::Read;

use serde::Deserialize;
use serde_json::{Value, json};
use sframe::CipherSuite;
use sframe::frame::{EncryptedFrameView, MediaFrameView, MonotonicCounter};
use sframe::header::SframeHeader;
use sframe::key::{DecryptionKey, EncryptionKey};
use sha2::{Digest, Sha256};

const SUITE: CipherSuite = CipherSuite::AesGcm128Sha256;

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Result<Vec<u8>, String> {
    if s.len() % 2 != 0 {
        return Err("odd hex length".into());
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|e| e.to_string()))
        .collect()
}

fn encrypt(key: &[u8], kid: u64, ctr: u64, meta: &[u8], plain: &[u8]) -> Vec<u8> {
    let enc = EncryptionKey::derive_from(SUITE, kid, key).expect("derive key");
    let mut counter = MonotonicCounter::with_start_value(ctr, u64::MAX);
    let mut buf = Vec::new();
    MediaFrameView::try_with_meta_data(&mut counter, plain, meta)
        .expect("counter")
        .encrypt_into(&enc, &mut buf)
        .expect("encrypt");
    buf
}

fn vectors() {
    // Fixed, public test material. Not a secret anywhere.
    let key: Vec<u8> = (0u8..16).map(|i| i.wrapping_mul(17).wrapping_add(3)).collect();
    let plain: Vec<u8> = (0u16..300).map(|i| (i * 7 % 251) as u8).collect();
    let vp8_key_prefix = [0x50u8, 0x2c, 0x00, 0x9d, 0x01, 0x2a, 0x80, 0x02, 0x68, 0x01];
    let cases: Vec<(u64, u64, &[u8], &[u8])> = vec![
        (0, 0, &[], &plain[..1]),
        (7, 7, &[], &plain[..50]),
        (8, 8, &vp8_key_prefix[..3], &plain[..100]),
        (255, 256, &vp8_key_prefix, &plain),
        (0x12_3456, 0xffff_ffff, &vp8_key_prefix[..3], &plain[..200]),
        ((1 << 40) + 5, (1 << 53) - 1, &[], &plain[..64]),
        (u64::MAX, u64::MAX - 1, &vp8_key_prefix, &plain[..17]),
    ];
    let vectors: Vec<Value> = cases
        .into_iter()
        .map(|(kid, ctr, meta, plain)| {
            let frame = encrypt(&key, kid, ctr, meta, plain);
            json!({
                "kid": kid.to_string(),
                "ctr": ctr.to_string(),
                "metaHex": hex(meta),
                "plainHex": hex(plain),
                "frameHex": hex(&frame),
            })
        })
        .collect();
    println!(
        "{}",
        json!({ "cipherSuite": SUITE as u16, "keyHex": hex(&key), "vectors": vectors })
    );
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DecryptInput {
    key_hex: String,
    frames: Vec<FrameInput>,
    /// Also print the decrypted frame (`plainHex`), for the plaintext-leak comparison.
    #[serde(default)]
    include_plain: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FrameInput {
    hex: String,
    meta_len: usize,
}

fn decrypt_one(key: &[u8], f: &FrameInput, include_plain: bool) -> Value {
    let attempt = || -> Result<Value, String> {
        let frame = unhex(&f.hex)?;
        if f.meta_len > frame.len() {
            return Err("metaLen beyond frame".into());
        }
        let (meta, rest) = frame.split_at(f.meta_len);
        let header = SframeHeader::deserialize(rest).map_err(|e| e.to_string())?;
        let dec = DecryptionKey::derive_from(SUITE, header.key_id(), key).map_err(|e| e.to_string())?;
        let view = EncryptedFrameView::try_with_meta_data(rest, meta).map_err(|e| e.to_string())?;
        let mut buf = Vec::new();
        let media = view.decrypt_into(&dec, &mut buf).map_err(|e| e.to_string())?;
        let mut h = Sha256::new();
        h.update(media.meta_data());
        h.update(media.payload());
        let mut out = json!({
            "ok": true,
            "kid": header.key_id().to_string(),
            "ctr": header.counter().to_string(),
            "sha256": hex(&h.finalize()),
            "plainLen": media.meta_data().len() + media.payload().len(),
        });
        if include_plain {
            out["plainHex"] = json!(format!("{}{}", hex(media.meta_data()), hex(media.payload())));
        }
        Ok(out)
    };
    attempt().unwrap_or_else(|e| json!({ "ok": false, "error": e }))
}

fn decrypt() -> Result<(), String> {
    let mut input = String::new();
    std::io::stdin()
        .read_to_string(&mut input)
        .map_err(|e| e.to_string())?;
    let input: DecryptInput = serde_json::from_str(&input).map_err(|e| e.to_string())?;
    let key = unhex(&input.key_hex)?;
    let results: Vec<Value> = input
        .frames
        .iter()
        .map(|f| decrypt_one(&key, f, input.include_plain))
        .collect();
    println!("{}", json!({ "results": results }));
    Ok(())
}

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("vectors") => vectors(),
        Some("decrypt") => {
            if let Err(e) = decrypt() {
                eprintln!("sframe-check: {e}");
                std::process::exit(1);
            }
        }
        _ => {
            eprintln!("usage: sframe-check vectors | sframe-check decrypt < input.json");
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_with_metadata() {
        let key = [9u8; 16];
        let frame = encrypt(&key, 1234, 99, b"abc", b"secret payload");
        assert_eq!(&frame[..3], b"abc");
        let r = decrypt_one(&key, &FrameInput { hex: hex(&frame), meta_len: 3 }, true);
        assert_eq!(r["ok"], true);
        assert_eq!(r["kid"], "1234");
        assert_eq!(r["ctr"], "99");
        assert_eq!(r["plainHex"], hex(b"abcsecret payload"));
        let wrong = decrypt_one(&[8u8; 16], &FrameInput { hex: hex(&frame), meta_len: 3 }, false);
        assert_eq!(wrong["ok"], false);
        // Tampering with the cleartext metadata breaks authentication.
        let mut tampered = frame.clone();
        tampered[0] ^= 1;
        let t = decrypt_one(&key, &FrameInput { hex: hex(&tampered), meta_len: 3 }, false);
        assert_eq!(t["ok"], false);
    }
}

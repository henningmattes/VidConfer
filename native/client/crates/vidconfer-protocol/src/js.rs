//! Small helpers that reproduce the JavaScript semantics the TypeScript protocol relies on:
//! truthiness, `String(x)`, `Number.isSafeInteger`, `String.prototype.trim`, UTF-16 lengths
//! and jose's lenient base64url decoding.

use base64::alphabet::URL_SAFE;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig, URL_SAFE_NO_PAD};
use base64::engine::DecodePaddingMode;
use base64::Engine;
use serde_json::Value;

/// `Number.MAX_SAFE_INTEGER`.
pub const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

const LENIENT: GeneralPurpose = GeneralPurpose::new(
    &URL_SAFE,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

/// base64url without padding, as produced by jose's `base64url.encode`.
pub fn b64url_encode(bytes: impl AsRef<[u8]>) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Decoding comparable to jose's `base64url.decode` (`Uint8Array.fromBase64` with the
/// base64url alphabet in "loose" mode): ASCII whitespace is skipped, padding is optional.
pub fn b64url_decode(input: &str) -> Option<Vec<u8>> {
    let cleaned: String = input
        .chars()
        .filter(|c| !matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{000C}'))
        .collect();
    LENIENT.decode(cleaned.as_bytes()).ok()
}

/// JavaScript truthiness of a JSON value (`undefined` is represented by `None`).
pub fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(_)) | Some(Value::Object(_)) => true,
    }
}

/// An approximation of JavaScript's `String(value)` for JSON values.
pub fn js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".into(),
        Some(Value::Null) => "null".into(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => number_to_string(n),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| match v {
                Value::Null => String::new(),
                other => js_string(Some(other)),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".into(),
    }
}

fn number_to_string(n: &serde_json::Number) -> String {
    if let Some(i) = n.as_i64() {
        return i.to_string();
    }
    if let Some(u) = n.as_u64() {
        return u.to_string();
    }
    let f = n.as_f64().unwrap_or(f64::NAN);
    if f.fract() == 0.0 && f.abs() < 1e21 {
        format!("{f:.0}")
    } else {
        f.to_string()
    }
}

/// `typeof value === 'number'` and the numeric value.
pub fn number(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(n)) => n.as_f64(),
        _ => None,
    }
}

/// `Number.isSafeInteger(value)` and the integer value.
pub fn safe_integer(value: Option<&Value>) -> Option<i64> {
    let Some(Value::Number(n)) = value else {
        return None;
    };
    if let Some(i) = n.as_i64() {
        return (i.abs() <= MAX_SAFE_INTEGER).then_some(i);
    }
    if let Some(u) = n.as_u64() {
        return (u <= MAX_SAFE_INTEGER as u64).then_some(u as i64);
    }
    let f = n.as_f64()?;
    (f.is_finite() && f.fract() == 0.0 && f.abs() <= MAX_SAFE_INTEGER as f64).then_some(f as i64)
}

/// Strict string equality with a JSON value (`value === expected`).
pub fn str_eq(value: Option<&Value>, expected: &str) -> bool {
    matches!(value, Some(Value::String(s)) if s == expected)
}

/// The length of a string in UTF-16 code units, like JavaScript's `.length`.
pub fn utf16_len(value: &str) -> usize {
    value.encode_utf16().count()
}

/// Characters removed by `String.prototype.trim` (WhiteSpace and LineTerminator), which is
/// also the set `\s` matches in a JavaScript regular expression.
pub fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{0009}'
            | '\u{000A}'
            | '\u{000B}'
            | '\u{000C}'
            | '\u{000D}'
            | '\u{0020}'
            | '\u{00A0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200A}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202F}'
            | '\u{205F}'
            | '\u{3000}'
            | '\u{FEFF}'
    )
}

pub fn js_trim(value: &str) -> &str {
    value.trim_matches(is_js_whitespace)
}

/// `value.slice(0, units)` measured in UTF-16 code units. JavaScript may leave a lone high
/// surrogate when the cut splits a pair; Rust strings cannot hold one, so the whole pair is
/// dropped instead (documented divergence).
pub fn utf16_prefix(value: &str, units: usize) -> &str {
    let mut used = 0;
    for (index, c) in value.char_indices() {
        let width = c.len_utf16();
        if used + width > units {
            return &value[..index];
        }
        used += width;
    }
    value
}

/// `/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i`
pub fn is_uuid(value: &str) -> bool {
    let b = value.as_bytes();
    if b.len() != 36 {
        return false;
    }
    for (i, &c) in b.iter().enumerate() {
        let ok = match i {
            8 | 13 | 18 | 23 => c == b'-',
            14 => c == b'4',
            19 => matches!(c, b'8' | b'9' | b'a' | b'b' | b'A' | b'B'),
            _ => c.is_ascii_hexdigit(),
        };
        if !ok {
            return false;
        }
    }
    true
}

/// `/^[A-Za-z0-9_-]{43}$/`
pub fn is_token(value: &str) -> bool {
    value.len() == 43 && value.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

/// `/^a=fingerprint:sha-256 [0-9A-F:]+\r?$/m` with JavaScript's multiline semantics
/// (`^`/`$` also match around `\n`, `\r`, U+2028 and U+2029).
pub fn has_sha256_fingerprint(sdp: &str) -> bool {
    const PREFIX: &str = "a=fingerprint:sha-256 ";
    let is_terminator = |c: char| matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}');
    let mut line_start = true;
    for (index, c) in sdp.char_indices() {
        if line_start && sdp[index..].starts_with(PREFIX) {
            let rest = &sdp[index + PREFIX.len()..];
            let run = rest
                .char_indices()
                .find(|(_, c)| !(c.is_ascii_digit() || ('A'..='F').contains(c) || *c == ':'))
                .map(|(i, _)| i)
                .unwrap_or(rest.len());
            if run > 0 {
                match rest[run..].chars().next() {
                    None => return true,
                    Some(next) if is_terminator(next) => return true,
                    Some(_) => {}
                }
            }
        }
        line_start = is_terminator(c);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn uuid_and_token_patterns() {
        assert!(is_uuid("0b9f1d4e-1c2d-4e5f-8a9b-0c1d2e3f4a5b"));
        assert!(is_uuid("0B9F1D4E-1C2D-4E5F-BA9B-0C1D2E3F4A5B"));
        assert!(!is_uuid("0b9f1d4e-1c2d-3e5f-8a9b-0c1d2e3f4a5b"));
        assert!(!is_uuid("0b9f1d4e-1c2d-4e5f-7a9b-0c1d2e3f4a5b"));
        assert!(is_token("abcdefghijklmnopqrstuvwxyzABCDEFGHIJ-_01234"));
        assert!(!is_token("abcdefghijklmnopqrstuvwxyzABCDEFGHIJ-_0123+"));
    }

    #[test]
    fn fingerprint_regex_is_multiline() {
        assert!(has_sha256_fingerprint("v=0\r\na=fingerprint:sha-256 AA:BB:CC:DD\r\n"));
        assert!(has_sha256_fingerprint("a=fingerprint:sha-256 AA"));
        assert!(!has_sha256_fingerprint("v=0\r\na=fingerprint:sha-256 aa:bb\r\n"));
        assert!(!has_sha256_fingerprint("v=0\r\n a=fingerprint:sha-256 AA:BB\r\n"));
        assert!(!has_sha256_fingerprint("v=0\r\na=fingerprint:sha-256 AA:BB x\r\n"));
        assert!(!has_sha256_fingerprint("v=0\r\n"));
    }

    #[test]
    fn js_semantics() {
        assert!(!truthy(Some(&json!(0))));
        assert!(truthy(Some(&json!({}))));
        assert_eq!(js_string(Some(&json!(["a", null, 1]))), "a,,1");
        assert_eq!(safe_integer(Some(&json!(3.0))), Some(3));
        assert_eq!(safe_integer(Some(&json!(3.5))), None);
        assert_eq!(safe_integer(Some(&json!(9_007_199_254_740_992u64))), None);
        assert_eq!(js_trim("\u{FEFF} a \u{3000}"), "a");
        assert_eq!(js_trim("\u{0085}a"), "\u{0085}a");
        assert_eq!(utf16_prefix("ab\u{1F600}", 3), "ab");
        assert_eq!(utf16_prefix("ab\u{1F600}", 4), "ab\u{1F600}");
        assert_eq!(b64url_decode("YQ").unwrap(), b"a");
        assert_eq!(b64url_decode("YQ==").unwrap(), b"a");
        assert!(b64url_decode("Y+Q").is_none());
    }
}

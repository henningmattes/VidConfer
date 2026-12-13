//! Compact JWS/JWT with exactly the checks of `jwt()` and `verify()` in
//! `packages/protocol/crypto.ts` (jose `SignJWT`/`jwtVerify` plus the extra header and
//! claim checks of the TypeScript code).

use hmac::{Hmac, Mac};
use p256::ecdsa::signature::{Signer, Verifier};
use p256::ecdsa::{Signature, SigningKey, VerifyingKey};
use serde_json::{Map, Value};
use sha2::Sha256;
use subtle::ConstantTimeEq;

use crate::js::{b64url_decode, b64url_encode, is_uuid, number, str_eq, truthy};
use crate::{Error, Result, AUD};

/// jose `clockTolerance` used by the protocol.
pub const CLOCK_TOLERANCE: i64 = 3;

/// The purpose (`typ`) of a token. `VC-INVITE` is HS256, everything else ES256.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    Invite,
    Admission,
    Signal,
    Admin,
    Renew,
    ChatDelete,
    Mute,
    Possession,
    WhiteboardClear,
    /// A host-signed copy of the bare room state the server keeps for the host (`VC-STATE`).
    State,
}

impl Purpose {
    pub fn typ(self) -> &'static str {
        match self {
            Purpose::Invite => "VC-INVITE",
            Purpose::Admission => "VC-ADMISSION",
            Purpose::Signal => "VC-SIGNAL",
            Purpose::Admin => "VC-ADMIN",
            Purpose::Renew => "VC-RENEW",
            Purpose::ChatDelete => "VC-CHAT-DELETE",
            Purpose::Mute => "VC-MUTE",
            Purpose::Possession => "VC-POSSESSION",
            Purpose::WhiteboardClear => "VC-WB-CLEAR",
            Purpose::State => "VC-STATE",
        }
    }
    pub fn alg(self) -> &'static str {
        if self == Purpose::Invite {
            "HS256"
        } else {
            "ES256"
        }
    }
}

pub enum SignKey<'a> {
    Hmac(&'a [u8]),
    Ecdsa(&'a SigningKey),
}

pub enum VerifyKey<'a> {
    Hmac(&'a [u8]),
    Ecdsa(&'a VerifyingKey),
}

/// Signs `payload` like `jwt(payload, typ, seconds).sign(key)`. `now` is in seconds.
pub fn sign(
    mut payload: Map<String, Value>,
    purpose: Purpose,
    seconds: i64,
    key: SignKey<'_>,
    now: i64,
) -> Result<String> {
    let header = serde_json::json!({ "alg": purpose.alg(), "typ": purpose.typ() });
    payload.insert("iss".into(), AUD.into());
    payload.insert("aud".into(), format!("{AUD}:{}", purpose.typ()).into());
    payload.insert("iat".into(), now.into());
    payload.insert("nbf".into(), (now - 2).into());
    payload.insert("exp".into(), (now + seconds).into());
    payload.insert("jti".into(), uuid::Uuid::new_v4().to_string().into());
    let signing_input = format!(
        "{}.{}",
        b64url_encode(serde_json::to_vec(&header)?),
        b64url_encode(serde_json::to_vec(&payload)?)
    );
    let signature = match (purpose.alg(), key) {
        ("HS256", SignKey::Hmac(secret)) => {
            let mut mac = Hmac::<Sha256>::new_from_slice(secret).map_err(|_| Error::Key)?;
            mac.update(signing_input.as_bytes());
            mac.finalize().into_bytes().to_vec()
        }
        ("ES256", SignKey::Ecdsa(key)) => {
            let signature: Signature = key.sign(signing_input.as_bytes());
            signature.to_bytes().to_vec()
        }
        _ => return Err(Error::Key),
    };
    Ok(format!("{signing_input}.{}", b64url_encode(signature)))
}

/// Header and claims of a compact JWS without verifying anything (jose `decodeJwt`).
pub fn decode_unverified(token: &str) -> Result<Map<String, Value>> {
    let mut parts = token.split('.');
    let (Some(_), Some(payload), Some(_), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(Error::Signature);
    };
    let bytes = b64url_decode(payload).ok_or(Error::Signature)?;
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(Value::Object(map)) => Ok(map),
        _ => Err(Error::Signature),
    }
}

fn normalize_typ(value: &str) -> String {
    let lower = value.to_ascii_lowercase();
    lower.strip_prefix("application/").map(str::to_owned).unwrap_or(lower)
}

/// `verify(token, key, typ, age, historicalAt)` from crypto.ts.
///
/// `real_now` is the current time in seconds. `historical_at` replaces the time jose uses
/// for its claim checks (`currentDate`), in seconds; the additional checks of crypto.ts keep
/// using the real time, exactly like the TypeScript code.
pub fn verify(
    token: &str,
    key: VerifyKey<'_>,
    purpose: Purpose,
    age: i64,
    historical_at: Option<i64>,
    real_now: i64,
) -> Result<Map<String, Value>> {
    if token.len() > 100_000 {
        return Err(Error::Signature);
    }
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return Err(Error::Signature);
    }
    let header = match b64url_decode(parts[0]).and_then(|b| serde_json::from_slice(&b).ok()) {
        Some(Value::Object(map)) => map,
        _ => return Err(Error::Signature),
    };
    // jose: algorithm allow-list, then signature.
    if !str_eq(header.get("alg"), purpose.alg()) {
        return Err(Error::Signature);
    }
    if truthy(header.get("crit")) {
        return Err(Error::Signature);
    }
    let signature = b64url_decode(parts[2]).ok_or(Error::Signature)?;
    let signing_input = &token[..parts[0].len() + 1 + parts[1].len()];
    let valid = match key {
        VerifyKey::Hmac(secret) => {
            let mut mac = Hmac::<Sha256>::new_from_slice(secret).map_err(|_| Error::Key)?;
            mac.update(signing_input.as_bytes());
            let expected = mac.finalize().into_bytes();
            expected.len() == signature.len() && bool::from(expected.ct_eq(&signature[..]))
        }
        VerifyKey::Ecdsa(key) => Signature::from_slice(&signature)
            .map(|sig| key.verify(signing_input.as_bytes(), &sig).is_ok())
            .unwrap_or(false),
    };
    if !valid {
        return Err(Error::Signature);
    }
    let payload = match b64url_decode(parts[1]).and_then(|b| serde_json::from_slice(&b).ok()) {
        Some(Value::Object(map)) => map,
        _ => return Err(Error::Claims),
    };
    // jose: typ, required claims, iss, aud, iat/nbf/exp, maxTokenAge.
    match header.get("typ") {
        Some(Value::String(typ)) if normalize_typ(typ) == normalize_typ(purpose.typ()) => {}
        _ => return Err(Error::Claims),
    }
    for claim in ["iat", "exp", "nbf", "jti", "iss", "aud"] {
        if !payload.contains_key(claim) {
            return Err(Error::Claims);
        }
    }
    if !str_eq(payload.get("iss"), AUD) {
        return Err(Error::Claims);
    }
    let audience = format!("{AUD}:{}", purpose.typ());
    let audience_ok = match payload.get("aud") {
        Some(Value::String(aud)) => *aud == audience,
        Some(Value::Array(items)) => items.iter().any(|a| str_eq(Some(a), &audience)),
        _ => false,
    };
    if !audience_ok {
        return Err(Error::Claims);
    }
    let jose_now = historical_at.unwrap_or(real_now) as f64;
    let tolerance = CLOCK_TOLERANCE as f64;
    let iat = number(payload.get("iat")).ok_or(Error::Claims)?;
    let nbf = number(payload.get("nbf")).ok_or(Error::Claims)?;
    let exp = number(payload.get("exp")).ok_or(Error::Claims)?;
    if nbf > jose_now + tolerance || exp <= jose_now - tolerance {
        return Err(Error::Expired);
    }
    let token_age = jose_now - iat;
    if token_age - tolerance > age as f64 || token_age < -tolerance {
        return Err(Error::Expired);
    }
    // Additional checks of crypto.ts.
    if truthy(header.get("jku"))
        || truthy(header.get("x5u"))
        || truthy(header.get("jwk"))
        || truthy(header.get("crit"))
    {
        return Err(Error::Purpose);
    }
    match payload.get("jti") {
        Some(Value::String(jti)) if is_uuid(jti) => {}
        _ => return Err(Error::Purpose),
    }
    if iat > (real_now + CLOCK_TOLERANCE) as f64 || exp - iat > (age + CLOCK_TOLERANCE) as f64 {
        return Err(Error::Purpose);
    }
    Ok(payload)
}

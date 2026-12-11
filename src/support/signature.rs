//! HMAC helpers: the ingest key derived from the API token (`IngestKey`) and the short-lived signature
//! the Rocketeers dashboard puts on the queue stats URL (`HorizonSignature`, mirrored by Ship's
//! `HorizonStatsUrl`).

use hmac::{Hmac, Mac};
use sha2::Sha256;

pub const STATS_PATH: &str = "rocketeers/horizon/stats";

pub const STATS_PURPOSE: &str = "horizon-stats";

/// The shared secret on every frame: the first 32 hex characters of an HMAC of the token, so the token
/// itself never crosses the agent's socket.
pub fn ingest_key(token: &str) -> String {
    let mut key = hmac_sha256_hex(token.as_bytes(), b"rocketeers-ingest");
    key.truncate(32);

    key
}

pub fn sign_stats(expires: i64, secret: &str) -> String {
    hmac_sha256_hex(secret.as_bytes(), format!("{STATS_PURPOSE}|{expires}").as_bytes())
}

/// Fails closed on a missing secret, a malformed expiry or one in the past. Like PHP's `empty()`, the
/// string "0" counts as missing.
pub fn verify_stats(signature: Option<&str>, expires: Option<&str>, secret: Option<&str>, now: i64) -> bool {
    let (Some(signature), Some(expires), Some(secret)) = (filled(signature), filled(expires), filled(secret)) else {
        return false;
    };

    if !expires.bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }

    let Ok(expires) = expires.parse::<i64>() else {
        return false;
    };

    if expires < now {
        return false;
    }

    constant_time_eq(sign_stats(expires, secret).as_bytes(), signature.as_bytes())
}

pub fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }

    left.iter()
        .zip(right)
        .fold(0u8, |difference, (a, b)| difference | (a ^ b))
        == 0
}

fn filled(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.is_empty() && *value != "0")
}

fn hmac_sha256_hex(key: &[u8], data: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("hmac accepts keys of any length");
    mac.update(data);

    hex::encode(mac.finalize().into_bytes())
}

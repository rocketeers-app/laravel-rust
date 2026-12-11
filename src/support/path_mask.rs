//! Masks credentials that some APIs carry in the URL path itself (`Rocketeers\Laravel\Ingest\PathMask`):
//! Telegram's `bot{id}:{token}` segment, webhook and signed-download tokens. Any long segment mixing
//! letters and digits is masked, except a UUID, which identifies a resource rather than granting access.

use std::sync::LazyLock;

use regex::Regex;

use super::uuid;

pub const MASK: &str = "*****";

pub const MIN_LENGTH: usize = 16;

static TELEGRAM_BOT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^bot[0-9]+:").expect("valid bot pattern"));

pub fn mask(path: &str) -> String {
    path.split('/').map(segment).collect::<Vec<_>>().join("/")
}

fn segment(segment: &str) -> String {
    if TELEGRAM_BOT.is_match(segment) {
        return format!("bot{MASK}");
    }

    if uuid::is_valid(segment) {
        return segment.to_owned();
    }

    let has_digit = segment.bytes().any(|byte| byte.is_ascii_digit());
    let has_letter = segment.bytes().any(|byte| byte.is_ascii_alphabetic());

    if segment.len() >= MIN_LENGTH && has_digit && has_letter {
        return MASK.to_owned();
    }

    segment.to_owned()
}

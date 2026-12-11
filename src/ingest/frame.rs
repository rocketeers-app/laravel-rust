//! The local wire format between app processes and the agent (`Rocketeers\Laravel\Ingest\Frame`): one
//! frame per connection, `{len}:v1:{key}:{body}`, where `len` counts the bytes after its own colon and
//! the body is NDJSON records or `PING`. The agent answers with one line and closes. The length prefix
//! lets the agent read a frame that arrives in pieces without scanning it, and refuse an oversized one
//! unread. Version and key are checked as soon as they have arrived, so a peer without the key never
//! gets the agent to hold more than a few bytes for it.

pub const VERSION: &str = "v1";

/// Everything after the length prefix.
pub const MAX_BYTES: usize = 4_194_304;

pub const PING: &str = "PING";
pub const OK: &str = "OK";
pub const PONG: &str = "PONG";
pub const ERR_KEY: &str = "ERR key";
pub const ERR_VERSION: &str = "ERR version";
pub const ERR_SIZE: &str = "ERR size";
pub const ERR_FULL: &str = "ERR full";
pub const ERR_PAUSED: &str = "ERR paused";
pub const ERR_MALFORMED: &str = "ERR malformed";

const MAX_PREFIX_DIGITS: usize = 7;

/// Room for `v1:{key}:`, with plenty to spare for a later version.
const MAX_HEADER_BYTES: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Parsed {
    Incomplete,
    Complete(Vec<u8>),
    Rejected(&'static str),
}

/// `None` when the frame would exceed `MAX_BYTES`, which no agent accepts.
pub fn encode(key: &str, body: &[u8]) -> Option<Vec<u8>> {
    let header = format!("{VERSION}:{key}:");
    let length = header.len() + body.len();

    if length > MAX_BYTES {
        return None;
    }

    let mut frame = format!("{length}:{header}").into_bytes();
    frame.extend_from_slice(body);

    Some(frame)
}

/// Parse what has arrived of a frame so far.
pub fn parse(buffer: &[u8], key: &str) -> Parsed {
    let colon = buffer.iter().position(|byte| *byte == b':');
    let prefix = &buffer[..colon.unwrap_or(buffer.len())];

    if !prefix.is_empty() && !prefix.iter().all(u8::is_ascii_digit) {
        return Parsed::Rejected(ERR_MALFORMED);
    }

    let length = parse_number(prefix);

    if prefix.len() > MAX_PREFIX_DIGITS || length > MAX_BYTES {
        return Parsed::Rejected(ERR_SIZE);
    }

    let Some(colon) = colon else {
        return Parsed::Incomplete;
    };

    if length == 0 {
        return Parsed::Rejected(ERR_MALFORMED);
    }

    let received = length.min(buffer.len() - colon - 1);
    let complete = received == length;
    let header_window = &buffer[colon + 1..colon + 1 + received.min(MAX_HEADER_BYTES)];
    let parts: Vec<&[u8]> = header_window.splitn(3, |byte| *byte == b':').collect();

    if parts.len() == 1 && !complete {
        return if received < MAX_HEADER_BYTES {
            Parsed::Incomplete
        } else {
            Parsed::Rejected(ERR_MALFORMED)
        };
    }

    if parts[0] != VERSION.as_bytes() {
        let looks_like_version =
            parts[0].len() > 1 && parts[0][0] == b'v' && parts[0][1..].iter().all(u8::is_ascii_digit);

        return Parsed::Rejected(if looks_like_version { ERR_VERSION } else { ERR_MALFORMED });
    }

    if parts.len() == 1 {
        return Parsed::Rejected(ERR_MALFORMED);
    }

    if parts.len() == 2 {
        return if complete || received >= MAX_HEADER_BYTES {
            Parsed::Rejected(ERR_MALFORMED)
        } else {
            Parsed::Incomplete
        };
    }

    if !crate::support::signature::constant_time_eq(key.as_bytes(), parts[1]) {
        return Parsed::Rejected(ERR_KEY);
    }

    if !complete {
        return Parsed::Incomplete;
    }

    let header = parts[0].len() + parts[1].len() + 2;

    Parsed::Complete(buffer[colon + 1 + header..colon + 1 + length].to_vec())
}

fn parse_number(digits: &[u8]) -> usize {
    digits.iter().fold(0usize, |total, digit| {
        total.saturating_mul(10).saturating_add((digit - b'0') as usize)
    })
}

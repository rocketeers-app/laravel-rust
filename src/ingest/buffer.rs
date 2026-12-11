//! Outgoing request records waiting to go to the agent (`Rocketeers\Laravel\Ingest\RecordBuffer`),
//! held once per process: every record carries its own trace id, so nothing needs a buffer per
//! execution. It is flushed when it reaches 500 records, a mebibyte, or ten seconds of age, every
//! second by a tick, when a command ends, and along with any error the process reports.

use std::sync::Mutex;
use std::time::Instant;

use super::client;
use super::endpoint::Endpoint;
use super::frame;

pub const MAX_LINES: usize = 500;
pub const MAX_BYTES: usize = 1_048_576;
pub const MAX_AGE_SECONDS: u64 = 10;

#[derive(Debug, Default)]
struct State {
    lines: Vec<String>,
    bytes: usize,
    oldest: Option<Instant>,
}

static BUFFER: Mutex<State> = Mutex::new(State {
    lines: Vec::new(),
    bytes: 0,
    oldest: None,
});

/// The agent the records go to, with the key their frames are signed with, as the last record found it.
static TARGET: Mutex<Option<(Endpoint, String)>> = Mutex::new(None);

/// Adds a record bound for the agent at `endpoint`; `true` when the buffer is now due for a flush.
pub fn push(line: String, endpoint: Endpoint, key: String) -> bool {
    if let Ok(mut target) = TARGET.lock() {
        *target = Some((endpoint, key));
    }

    let Ok(mut state) = BUFFER.lock() else {
        return false;
    };

    state.bytes += line.len() + 1;
    state.lines.push(line);
    state.oldest.get_or_insert_with(Instant::now);

    due(&state)
}

/// Takes every buffered record.
pub fn pull() -> Vec<String> {
    let Ok(mut state) = BUFFER.lock() else {
        return Vec::new();
    };

    state.bytes = 0;
    state.oldest = None;

    std::mem::take(&mut state.lines)
}

pub fn is_empty() -> bool {
    BUFFER.lock().map(|state| state.lines.is_empty()).unwrap_or(true)
}

pub fn len() -> usize {
    BUFFER.lock().map(|state| state.lines.len()).unwrap_or(0)
}

fn due(state: &State) -> bool {
    state.lines.len() >= MAX_LINES
        || state.bytes >= MAX_BYTES
        || state
            .oldest
            .is_some_and(|oldest| oldest.elapsed().as_secs() >= MAX_AGE_SECONDS)
}

fn frame_of(lines: &[String]) -> Option<(Endpoint, Vec<u8>)> {
    let (endpoint, key) = TARGET.lock().ok()?.clone()?;
    let frame = frame::encode(&key, lines.join("\n").as_bytes())?;

    Some((endpoint, frame))
}

/// Sends what is buffered to the agent. Records the agent does not take are dropped, as in PHP: they
/// are observations, not errors, and holding them would only grow the process.
pub async fn flush() {
    let lines = pull();

    if let Some((endpoint, frame)) = (!lines.is_empty()).then(|| frame_of(&lines)).flatten() {
        client::exchange(&endpoint, &frame).await;
    }
}

/// The blocking twin of [`flush`], for the end of a process where nothing can be awaited.
pub fn flush_blocking() {
    let lines = pull();

    if let Some((endpoint, frame)) = (!lines.is_empty()).then(|| frame_of(&lines)).flatten() {
        client::exchange_blocking(&endpoint, &frame);
    }
}

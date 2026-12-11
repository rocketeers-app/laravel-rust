//! The app side of the agent socket (`Rocketeers\Laravel\Ingest\AgentConnection`): one frame per
//! connection, one reply line back. Every step has a short timeout and every failure is silent,
//! because a missing or stuck agent must never slow the app down; after a failed connection the agent
//! counts as absent for ten seconds, so a dead socket is not retried on every report.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::buffer;
use super::endpoint::Endpoint;
use super::frame;
use crate::config::RocketeersConfig;
use crate::support::signature;

pub const CONNECT_TIMEOUT: Duration = Duration::from_millis(50);
pub const IO_TIMEOUT: Duration = Duration::from_millis(250);
pub const ABSENT_FOR: Duration = Duration::from_secs(10);
pub const MAX_REPLY_BYTES: usize = 128;

static ABSENT_UNTIL: Mutex<Option<Instant>> = Mutex::new(None);

pub fn endpoint(config: &RocketeersConfig) -> Endpoint {
    let framework = laravel::context::Context::current()
        .map(|_| laravel::config().app.storage_path("framework"))
        .unwrap_or_else(|| PathBuf::from("storage/framework"));

    Endpoint::from_config(config.ingest_uri.as_deref(), &framework)
}

/// Whether an agent looks present: ingest on, a token, a socket file, and no recent failure.
pub fn present(config: &RocketeersConfig) -> bool {
    if !config.ingest || config.token().is_none() {
        return false;
    }

    if ABSENT_UNTIL
        .lock()
        .map(|until| until.is_some_and(|until| Instant::now() < until))
        .unwrap_or(false)
    {
        return false;
    }

    endpoint(config).present()
}

fn mark_absent() {
    if let Ok(mut until) = ABSENT_UNTIL.lock() {
        *until = Some(Instant::now() + ABSENT_FOR);
    }
}

pub fn mark_present() {
    if let Ok(mut until) = ABSENT_UNTIL.lock() {
        *until = None;
    }
}

/// An error record line exactly as the PHP client writes it, so the agent's prefix check sees it.
pub fn error_line(trace_id: Option<&str>, payload_json: &str) -> String {
    format!(
        "{{\"t\":\"error\",\"v\":1,\"trace_id\":{},\"payload\":{payload_json}}}",
        serde_json::to_string(&trace_id).unwrap_or_else(|_| "null".to_owned())
    )
}

/// Hands an error to the agent in one frame with the outgoing requests buffered so far, so a
/// process that ends right after loses neither. `true` only when the agent answered `OK`.
pub async fn send_error(config: &RocketeersConfig, trace_id: Option<&str>, payload_json: &str) -> bool {
    if !present(config) {
        return false;
    }

    let mut lines = vec![error_line(trace_id, payload_json)];
    lines.extend(buffer::pull());

    matches!(send(config, &lines).await.as_deref(), Some(frame::OK))
}

/// Sends records in one frame and returns the agent's reply.
pub async fn send(config: &RocketeersConfig, lines: &[String]) -> Option<String> {
    let token = config.token()?;
    let body = lines.join("\n");
    let frame = frame::encode(&signature::ingest_key(token), body.as_bytes())?;

    exchange(&endpoint(config), &frame).await
}

pub async fn ping(config: &RocketeersConfig) -> Option<String> {
    let token = config.token()?;
    let frame = frame::encode(&signature::ingest_key(token), frame::PING.as_bytes())?;

    exchange(&endpoint(config), &frame).await
}

pub async fn exchange(endpoint: &Endpoint, frame: &[u8]) -> Option<String> {
    if !endpoint.present() {
        return None;
    }

    let reply = match (endpoint.path(), endpoint.address()) {
        #[cfg(unix)]
        (Some(path), _) => match tokio::time::timeout(CONNECT_TIMEOUT, tokio::net::UnixStream::connect(&path)).await {
            Ok(Ok(stream)) => talk(stream, frame).await,
            _ => None,
        },
        (_, Some(address)) => {
            match tokio::time::timeout(CONNECT_TIMEOUT, tokio::net::TcpStream::connect(address)).await {
                Ok(Ok(stream)) => talk(stream, frame).await,
                _ => None,
            }
        }
        _ => None,
    };

    match reply {
        Some(reply) => {
            mark_present();
            Some(reply)
        }
        None => {
            mark_absent();
            None
        }
    }
}

async fn talk<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(mut stream: S, frame: &[u8]) -> Option<String> {
    tokio::time::timeout(IO_TIMEOUT, stream.write_all(frame))
        .await
        .ok()?
        .ok()?;
    tokio::time::timeout(IO_TIMEOUT, stream.flush()).await.ok()?.ok()?;

    let mut reply = Vec::with_capacity(MAX_REPLY_BYTES);
    let mut chunk = [0u8; MAX_REPLY_BYTES];

    while reply.len() < MAX_REPLY_BYTES && !reply.contains(&b'\n') {
        let read = tokio::time::timeout(IO_TIMEOUT, stream.read(&mut chunk))
            .await
            .ok()?
            .ok()?;

        if read == 0 {
            break;
        }

        reply.extend_from_slice(&chunk[..read]);
    }

    reply_text(&reply)
}

/// The blocking twin, for flushing from a destructor where no runtime can be awaited.
pub fn exchange_blocking(endpoint: &Endpoint, frame: &[u8]) -> Option<String> {
    if !endpoint.present() {
        return None;
    }

    let reply = match (endpoint.path(), endpoint.address()) {
        #[cfg(unix)]
        (Some(path), _) => {
            let stream = std::os::unix::net::UnixStream::connect(path).ok()?;
            stream.set_read_timeout(Some(IO_TIMEOUT)).ok()?;
            stream.set_write_timeout(Some(IO_TIMEOUT)).ok()?;
            talk_blocking(stream, frame)
        }
        (_, Some(address)) => {
            let address = std::net::ToSocketAddrs::to_socket_addrs(address).ok()?.next()?;
            let stream = std::net::TcpStream::connect_timeout(&address, CONNECT_TIMEOUT).ok()?;
            stream.set_read_timeout(Some(IO_TIMEOUT)).ok()?;
            stream.set_write_timeout(Some(IO_TIMEOUT)).ok()?;
            talk_blocking(stream, frame)
        }
        _ => None,
    };

    if reply.is_none() {
        mark_absent();
    }

    reply
}

fn talk_blocking<S: Read + Write>(mut stream: S, frame: &[u8]) -> Option<String> {
    stream.write_all(frame).ok()?;
    stream.flush().ok()?;

    let mut reply = Vec::with_capacity(MAX_REPLY_BYTES);
    let mut chunk = [0u8; MAX_REPLY_BYTES];

    while reply.len() < MAX_REPLY_BYTES && !reply.contains(&b'\n') {
        let read = stream.read(&mut chunk).ok()?;

        if read == 0 {
            break;
        }

        reply.extend_from_slice(&chunk[..read]);
    }

    reply_text(&reply)
}

fn reply_text(reply: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(reply);
    let line = text
        .split('\n')
        .next()
        .unwrap_or_default()
        .trim_end_matches('\r')
        .to_owned();

    (!line.is_empty()).then_some(line)
}

//! The daemon behind `rocketeers:agent` (`Rocketeers\Laravel\Agent\Agent`): it takes frames from app
//! processes on a socket, spools their records and has the uploader send them on. Each connection gets
//! five seconds to deliver one frame and is answered with one line. On a stop it removes the socket
//! first, so clients fall back to posting directly, then keeps uploading for the drain period.

use std::future::Future;
use std::path::PathBuf;
use std::pin::pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{Notify, Semaphore};

use super::backoff::Backoff;
use super::log::Log;
use super::spool::{MAX_OUTGOING_BYTES, Spool};
use super::transport::{ReqwestTransport, Transport};
use super::uploader::Uploader;
use crate::ingest::endpoint::{Endpoint, MAX_PATH_BYTES};
use crate::ingest::frame::{self, Parsed};

pub const MAX_CONNECTIONS: usize = 256;
pub const CONNECTION_SECONDS: f64 = 5.0;
pub const BUSY_WAIT_SECONDS: f64 = 0.01;
pub const IDLE_WAIT_SECONDS: f64 = 1.0;
pub const STATS_SECONDS: f64 = 60.0;
pub const READ_BYTES: usize = 262_144;

pub struct Options {
    pub endpoint: Endpoint,
    pub key: String,
    pub base_url: String,
    pub token: String,
    pub version: String,
    pub drain: f64,
    pub stats: bool,
    pub max_memory_bytes: Option<u64>,
}

pub enum Listener {
    #[cfg(unix)]
    Unix(tokio::net::UnixListener, PathBuf),
    Tcp(tokio::net::TcpListener),
}

#[derive(Default)]
struct FrameStats {
    frames: usize,
    errors: usize,
    outgoing: usize,
    refused: usize,
}

struct Core {
    spool: Spool,
    paused: bool,
    version: String,
    key: String,
    stats: FrameStats,
    reported_key_mismatch: bool,
}

pub struct Agent {
    options: Options,
    log: Log,
    core: Arc<Mutex<Core>>,
    notify: Arc<Notify>,
    started: Instant,
}

impl Agent {
    pub fn new(options: Options, log: Log) -> Self {
        let core = Core {
            spool: Spool::new(),
            paused: false,
            version: options.version.clone(),
            key: options.key.clone(),
            stats: FrameStats::default(),
            reported_key_mismatch: false,
        };

        Self {
            options,
            log,
            core: Arc::new(Mutex::new(core)),
            notify: Arc::new(Notify::new()),
            started: Instant::now(),
        }
    }

    pub fn address(&self) -> &str {
        self.options.endpoint.uri()
    }

    /// Binds the socket: a stale unix socket file is replaced, and a new one is made group-writable
    /// (0660), so the web server's user can write to it when it shares the app user's group.
    pub async fn listen(&self) -> Result<Listener, String> {
        let endpoint = &self.options.endpoint;

        if let Some(path) = endpoint.path() {
            if endpoint.too_long() {
                return Err(format!(
                    "The socket path {} is {} bytes long, more than the {MAX_PATH_BYTES} a unix socket allows. Set ROCKETEERS_INGEST_URI to a shorter unix:// path, or to tcp://127.0.0.1:<port>.",
                    path.display(),
                    path.as_os_str().len()
                ));
            }

            return bind_unix(path);
        }

        let address = endpoint.address().unwrap_or_default();

        tokio::net::TcpListener::bind(address)
            .await
            .map(Listener::Tcp)
            .map_err(|error| format!("Could not listen on {}: {error}", endpoint.uri()))
    }

    /// Runs until `shutdown` resolves and the spool is drained (or the drain period is over).
    pub async fn run(self, listener: Listener, shutdown: impl Future<Output = ()>) {
        let transport = ReqwestTransport::default();

        self.run_with(listener, shutdown, transport).await;
    }

    pub async fn run_with<T: Transport>(self, listener: Listener, shutdown: impl Future<Output = ()>, transport: T) {
        let mut uploader = Uploader::new(
            transport,
            &self.options.base_url,
            &self.options.token,
            &format!("laravel-rust/{}", self.options.version),
            None,
            Backoff::default(),
            self.log.clone(),
        );
        let connections = Arc::new(Semaphore::new(MAX_CONNECTIONS));
        let mut listener = Some(listener);
        let mut shutdown = pin!(shutdown);
        let mut stopping = false;
        let mut drain_until = f64::INFINITY;
        let mut stats_since = self.now();

        loop {
            let now = self.now();

            if stopping && self.finished(&uploader, &connections, now, drain_until) {
                break;
            }

            let wait = Duration::from_secs_f64(self.timeout(&uploader, stopping, now));

            tokio::select! {
                accepted = accept(listener.as_ref()), if listener.is_some() && connections.available_permits() > 0 => {
                    if let (Some(stream), Ok(permit)) = (accepted, Arc::clone(&connections).try_acquire_owned()) {
                        let core = Arc::clone(&self.core);
                        let notify = Arc::clone(&self.notify);
                        let log = self.log.clone();
                        let started = self.started;

                        tokio::spawn(async move {
                            match stream {
                                #[cfg(unix)]
                                Stream::Unix(stream) => serve(stream, core, notify, log, started).await,
                                Stream::Tcp(stream) => serve(stream, core, notify, log, started).await,
                            }

                            drop(permit);
                        });
                    }
                }
                () = &mut shutdown, if !stopping => {
                    stopping = true;
                    drain_until = self.now() + self.options.drain;
                    self.close(listener.take());
                    self.log.info(&format!("Stopping: no longer accepting records, uploading what is left for up to {} seconds.", self.options.drain));
                }
                () = self.notify.notified() => {}
                () = tokio::time::sleep(wait) => {}
            }

            let now = self.now();

            uploader.pump(now, |force| {
                let mut core = self.core.lock().unwrap_or_else(PoisonError::into_inner);

                if force || stopping || core.spool.due(now) {
                    core.spool.take()
                } else {
                    None
                }
            });

            self.core.lock().unwrap_or_else(PoisonError::into_inner).paused = uploader.paused();
            self.report(&mut uploader, now, &mut stats_since);

            if !stopping && self.over_memory() {
                self.log.warning(
                    "memory",
                    "Memory use passed the limit; stopping so the supervisor starts a fresh agent.",
                    now,
                );
                stopping = true;
                drain_until = now + self.options.drain;
                self.close(listener.take());
            }
        }

        let core = self.core.lock().unwrap_or_else(PoisonError::into_inner);
        let left = core.spool.count() + uploader.holding();

        if left > 0 {
            self.log.warning(
                "shutdown",
                &format!("Stopped with {left} records not uploaded; they are lost."),
                self.now(),
            );
        } else {
            self.log.info("Stopped.");
        }
    }

    fn now(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    fn finished<T: Transport>(
        &self,
        uploader: &Uploader<T>,
        connections: &Semaphore,
        now: f64,
        drain_until: f64,
    ) -> bool {
        if now >= drain_until {
            return true;
        }

        if connections.available_permits() < MAX_CONNECTIONS || uploader.in_flight() > 0 {
            return false;
        }

        let core = self.core.lock().unwrap_or_else(PoisonError::into_inner);

        uploader.paused() || (core.spool.is_empty() && uploader.idle())
    }

    fn timeout<T: Transport>(&self, uploader: &Uploader<T>, stopping: bool, now: f64) -> f64 {
        if stopping || uploader.in_flight() > 0 {
            return BUSY_WAIT_SECONDS;
        }

        let core = self.core.lock().unwrap_or_else(PoisonError::into_inner);
        let mut timeout = IDLE_WAIT_SECONDS;

        if !core.spool.is_empty() {
            timeout = timeout.min(core.spool.due_in(now).max(uploader.ready_in(now)));
        }

        if !uploader.idle() {
            timeout = timeout.min(uploader.ready_in(now));
        }

        timeout.max(0.0)
    }

    fn close(&self, listener: Option<Listener>) {
        #[cfg(unix)]
        if let Some(Listener::Unix(_, path)) = &listener {
            std::fs::remove_file(path).ok();
        }

        drop(listener);
    }

    fn report<T: Transport>(&self, uploader: &mut Uploader<T>, now: f64, stats_since: &mut f64) {
        let mut core = self.core.lock().unwrap_or_else(PoisonError::into_inner);
        let dropped = core.spool.pull_dropped();

        if dropped > 0 {
            self.log.warning(
                "overflow",
                &format!(
                    "Dropped the {dropped} oldest outgoing requests to stay within {} MiB.",
                    MAX_OUTGOING_BYTES / 1_048_576
                ),
                now,
            );
        }

        if !self.options.stats || now - *stats_since < STATS_SECONDS {
            return;
        }

        let uploads = uploader.pull_stats();
        let stats = std::mem::take(&mut core.stats);

        self.log.debug(&format!(
            "Last {} seconds: {} frames with {} errors and {} outgoing requests, {} refused; {} batches with {} records uploaded, {} retries, {} records dropped; {} records ({} KiB) waiting.",
            (now - *stats_since).round(),
            stats.frames,
            stats.errors,
            stats.outgoing,
            stats.refused,
            uploads.batches,
            uploads.records,
            uploads.retries,
            uploads.dropped,
            core.spool.count() + uploader.holding(),
            core.spool.size().div_ceil(1024),
        ));

        *stats_since = now;
    }

    fn over_memory(&self) -> bool {
        self.options
            .max_memory_bytes
            .zip(resident_bytes())
            .is_some_and(|(limit, used)| used > limit)
    }
}

enum Stream {
    #[cfg(unix)]
    Unix(tokio::net::UnixStream),
    Tcp(tokio::net::TcpStream),
}

async fn accept(listener: Option<&Listener>) -> Option<Stream> {
    match listener? {
        #[cfg(unix)]
        Listener::Unix(listener, _) => listener.accept().await.ok().map(|(stream, _)| Stream::Unix(stream)),
        Listener::Tcp(listener) => listener.accept().await.ok().map(|(stream, _)| Stream::Tcp(stream)),
    }
}

#[cfg(unix)]
fn bind_unix(path: PathBuf) -> Result<Listener, String> {
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};

    if std::fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.file_type().is_socket()) {
        std::fs::remove_file(&path).ok();
    }

    let listener = tokio::net::UnixListener::bind(&path)
        .map_err(|error| format!("Could not listen on unix://{}: {error}", path.display()))?;

    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o660)).ok();

    Ok(Listener::Unix(listener, path))
}

#[cfg(not(unix))]
fn bind_unix(path: PathBuf) -> Result<Listener, String> {
    Err(format!(
        "Unix sockets are not available here; set ROCKETEERS_INGEST_URI to tcp://127.0.0.1:<port> instead of {}.",
        path.display()
    ))
}

/// Reads one frame within the connection's deadline and answers it with one line.
async fn serve<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    core: Arc<Mutex<Core>>,
    notify: Arc<Notify>,
    log: Log,
    started: Instant,
) {
    let key = core.lock().unwrap_or_else(PoisonError::into_inner).key.clone();
    let deadline = tokio::time::sleep(Duration::from_secs_f64(CONNECTION_SECONDS));
    let mut deadline = pin!(deadline);
    let mut buffer = Vec::new();
    let mut chunk = vec![0u8; READ_BYTES];

    let reply = loop {
        tokio::select! {
            read = stream.read(&mut chunk) => {
                let Ok(read) = read else {
                    return;
                };

                if read == 0 {
                    return;
                }

                buffer.extend_from_slice(&chunk[..read]);

                match frame::parse(&buffer, &key) {
                    Parsed::Incomplete => continue,
                    Parsed::Complete(body) => break take(&core, &body, started.elapsed().as_secs_f64(), &log),
                    Parsed::Rejected(reply) => break reply.to_owned(),
                }
            }
            () = &mut deadline => return,
        }
    };

    {
        let mut core = core.lock().unwrap_or_else(PoisonError::into_inner);

        if reply != frame::OK && !reply.starts_with(frame::PONG) {
            core.stats.refused += 1;
        }

        if reply == frame::ERR_KEY && !core.reported_key_mismatch {
            core.reported_key_mismatch = true;
            log.warning(
                "key",
                "Refused a frame signed with another key. Restart the agent after rotating ROCKETEERS_API_TOKEN, so it uses the same token as the app.",
                started.elapsed().as_secs_f64(),
            );
        }
    }

    stream.write_all(format!("{reply}\n").as_bytes()).await.ok();
    stream.shutdown().await.ok();

    if reply == frame::OK {
        notify.notify_one();
    }
}

fn take(core: &Mutex<Core>, body: &[u8], now: f64, log: &Log) -> String {
    let mut core = core.lock().unwrap_or_else(PoisonError::into_inner);

    if body == frame::PING.as_bytes() {
        return format!("{} {}", frame::PONG, core.version);
    }

    if core.paused {
        return frame::ERR_PAUSED.to_owned();
    }

    let (errors, others) = Spool::classify(&String::from_utf8_lossy(body));

    if errors.is_empty() && others.is_empty() {
        return frame::ERR_MALFORMED.to_owned();
    }

    let (error_count, outgoing_count) = (errors.len(), others.len());

    if !core.spool.push(errors, others, now) {
        log.warning(
            "full",
            "The error queue is full; clients send errors directly until uploads catch up.",
            now,
        );

        return frame::ERR_FULL.to_owned();
    }

    core.stats.frames += 1;
    core.stats.errors += error_count;
    core.stats.outgoing += outgoing_count;

    frame::OK.to_owned()
}

/// The process's resident memory, where the platform tells it cheaply.
fn resident_bytes() -> Option<u64> {
    let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
    let pages: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;

    Some(pages * 4096)
}

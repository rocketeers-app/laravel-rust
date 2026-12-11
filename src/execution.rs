//! What one request, job or command does under one trace id. The state lives in the application's
//! context (`laravel::context::once`), which every request, job attempt, command, scheduled task and
//! tick gets fresh and which `task::spawn` and `task::background` share, so the reporter, the recorder
//! and the background delivery all see the same execution. Whether outgoing requests are recorded is
//! decided once, when the execution starts, so a sampled-out one records none rather than a subset.

use std::future::Future;
use std::pin::pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Poll, Waker};

use laravel::context::Context;
use laravel::queue::events::JobInfo;

use crate::config::RocketeersConfig;
use crate::support::uuid;

pub const MAX_NAME_LENGTH: usize = 255;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Request,
    Job,
    Command,
}

impl Kind {
    /// The `execution_type` Ship accepts: anything that is neither a request nor a job is a command.
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Request => "request",
            Kind::Job => "job",
            Kind::Command => "command",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Job {
    pub id: String,
    pub name: String,
    pub connection: String,
    pub queue: String,
    pub attempt: u32,
}

impl From<&JobInfo> for Job {
    fn from(job: &JobInfo) -> Self {
        Self {
            id: job.id.to_string(),
            name: job.name.clone(),
            connection: job.connection.clone(),
            queue: job.queue.clone(),
            attempt: job.attempt,
        }
    }
}

#[derive(Debug)]
pub struct Execution {
    trace_id: String,
    sampled: bool,
    is_request: bool,
    parts: Mutex<Option<Arc<laravel::axum::http::request::Parts>>>,
    job: Mutex<Option<Job>>,
}

impl Execution {
    fn new() -> Self {
        let sample_rate = RocketeersConfig::current().map_or(1.0, |config| config.sample_rate);

        Self {
            trace_id: uuid::v4(),
            sampled: roll(sample_rate),
            is_request: Context::current().is_some_and(|context| context.is_request()),
            parts: Mutex::new(None),
            job: Mutex::new(None),
        }
    }

    pub fn trace_id(&self) -> &str {
        &self.trace_id
    }

    pub fn sampled(&self) -> bool {
        self.sampled
    }

    pub fn kind(&self) -> Kind {
        if self.is_request {
            Kind::Request
        } else if self.job().is_some() {
            Kind::Job
        } else {
            Kind::Command
        }
    }

    /// The route pattern for a request (without its leading slash, as PHP's `$route->uri()` gives it),
    /// the job's name, or the command the process was started with.
    pub fn name(&self) -> Option<String> {
        let name = match self.kind() {
            Kind::Request => self.route(),
            Kind::Job => self.job().map(|job| job.name),
            Kind::Command => command_name(),
        }?;

        Some(name.chars().take(MAX_NAME_LENGTH).collect())
    }

    pub fn set_parts(&self, parts: laravel::axum::http::request::Parts) {
        *self.parts.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(parts));
    }

    pub fn parts(&self) -> Option<Arc<laravel::axum::http::request::Parts>> {
        self.parts.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn set_job(&self, job: Job) {
        *self.job.lock().unwrap_or_else(PoisonError::into_inner) = Some(job);
    }

    pub fn job(&self) -> Option<Job> {
        self.job.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn route(&self) -> Option<String> {
        let parts = self.parts()?;
        let request = crate::report::request::rebuild(&parts);
        let route = request.current_route()?;

        Some(route.uri().trim_start_matches('/').to_owned())
            .filter(|uri| !uri.is_empty())
            .or(Some("/".to_owned()))
    }
}

/// A command that ends hands its last outgoing requests to the agent: one-off commands run no ticks,
/// so nothing else would. Requests and jobs leave theirs to the tick of their long-lived process.
impl Drop for Execution {
    fn drop(&mut self) {
        if self.kind() == Kind::Command && !crate::ingest::buffer::is_empty() {
            crate::ingest::buffer::flush_blocking();
        }
    }
}

/// The execution of the current application context, created on first use. `None` outside the
/// application, where there is nothing to attribute work to.
pub fn current() -> Option<Arc<Execution>> {
    Context::current()?;

    let mut future = pin!(laravel::context::once(|| async { Arc::new(Execution::new()) }));

    match future.as_mut().poll(&mut std::task::Context::from_waker(Waker::noop())) {
        Poll::Ready(execution) => Some(execution),
        Poll::Pending => None,
    }
}

/// The command name: argv[1] of a console process, or `serve` for the bare binary.
pub fn command_name() -> Option<String> {
    let mut args = std::env::args().skip(1).filter(|arg| !arg.starts_with('-'));

    Some(args.next().unwrap_or_else(|| "serve".to_owned()))
}

fn roll(sample_rate: f64) -> bool {
    if sample_rate >= 1.0 {
        return true;
    }

    if sample_rate <= 0.0 {
        return false;
    }

    uuid::random_unit() < sample_rate
}

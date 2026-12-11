//! Records outgoing requests from the spans Laravel for Rust's HTTP client opens for every attempt
//! (`http_client`, target `laravel::http::client`), whichever client sent it: the shared one, a
//! dedicated one, the framework's own mail and Slack clients, or a fake. The layer listens at INFO only,
//! so it never lowers the level the framework's fast paths check, and it does nothing unless an agent
//! is running: without one, no outgoing request is recorded, as in the PHP package.

use std::time::{Instant, SystemTime};

use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Level, Subscriber};
use tracing_subscriber::filter::{Filtered, Targets};
use tracing_subscriber::layer::{Context, Layer};
use tracing_subscriber::registry::LookupSpan;

use super::buffer;
use super::client;
use super::record::{self, Attempt};
use crate::config::RocketeersConfig;
use crate::execution::{self, Execution};
use crate::report::delivery;
use crate::support::signature;

pub const CLIENT_TARGET: &str = "laravel::http::client";
pub const CLIENT_SPAN: &str = "http_client";
pub const QUEUE_TARGET: &str = "laravel::queue";
pub const JOB_SPAN: &str = "job";

tokio::task_local! {
    static WITHOUT_RECORDING: ();
}

/// Runs `future` without recording its outgoing requests: the equivalent of PHP's
/// `Http::withoutRecording()`, for calls that are noise on the dashboard or must not leave a trace.
pub async fn without_recording<F: IntoFuture>(future: F) -> F::Output {
    WITHOUT_RECORDING.scope((), future.into_future()).await
}

pub fn recording_paused() -> bool {
    WITHOUT_RECORDING.try_with(|_| ()).is_ok()
}

/// The layer with its filter: only the client's and the queue's INFO spans reach it.
pub fn layer<S>() -> Filtered<OutgoingRequests, Targets, S>
where
    S: Subscriber + for<'lookup> LookupSpan<'lookup>,
{
    OutgoingRequests.with_filter(
        Targets::new()
            .with_target(CLIENT_TARGET, Level::INFO)
            .with_target(QUEUE_TARGET, Level::INFO),
    )
}

pub struct OutgoingRequests;

struct Pending {
    attempt: Attempt,
    execution: std::sync::Arc<Execution>,
    endpoint: super::endpoint::Endpoint,
    key: String,
    started: Instant,
    started_at: SystemTime,
    answered: Option<Instant>,
}

struct JobName(String);

impl<S> Layer<S> for OutgoingRequests
where
    S: Subscriber + for<'lookup> LookupSpan<'lookup>,
{
    fn on_new_span(&self, attributes: &Attributes<'_>, id: &Id, ctx: Context<'_, S>) {
        let metadata = attributes.metadata();
        let Some(span) = ctx.span(id) else {
            return;
        };

        if metadata.name() == JOB_SPAN && metadata.target().starts_with(QUEUE_TARGET) {
            let mut fields = Fields::default();
            attributes.record(&mut fields);

            if let Some(job) = fields.job {
                span.extensions_mut().insert(JobName(job));
            }

            return;
        }

        if metadata.name() != CLIENT_SPAN || metadata.target() != CLIENT_TARGET {
            return;
        }

        let Some(pending) = start() else {
            return;
        };

        let mut fields = Fields::default();
        attributes.record(&mut fields);

        span.extensions_mut().insert(Pending {
            attempt: fields.into_attempt(),
            ..pending
        });
    }

    fn on_record(&self, id: &Id, values: &Record<'_>, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(id) else {
            return;
        };
        let mut extensions = span.extensions_mut();
        let Some(pending) = extensions.get_mut::<Pending>() else {
            return;
        };

        let mut fields = Fields::default();
        values.record(&mut fields);

        if let Some(status) = fields.status {
            pending.attempt.status = Some(status);
            pending.answered.get_or_insert_with(Instant::now);
        }
    }

    fn on_close(&self, id: Id, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(&id) else {
            return;
        };
        let Some(pending) = span.extensions_mut().remove::<Pending>() else {
            return;
        };

        let job = span
            .scope()
            .skip(1)
            .find_map(|ancestor| ancestor.extensions().get::<JobName>().map(|job| job.0.clone()));
        let (kind, name) = match job {
            Some(job) => ("job", Some(job)),
            None => (pending.execution.kind().as_str(), pending.execution.name()),
        };
        let duration = pending.answered.unwrap_or_else(Instant::now) - pending.started;
        let line = record::line(
            &pending.attempt,
            pending.started_at,
            duration,
            &record::Execution {
                trace_id: pending.execution.trace_id(),
                kind,
                name: name.as_deref(),
            },
        );

        if buffer::push(line, pending.endpoint, pending.key)
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            runtime.spawn(buffer::flush());
        }
    }
}

/// Whether this attempt is recorded: the app reports from this environment, outgoing requests are on,
/// an agent is running, and the execution is sampled and not inside `without_recording`.
fn start() -> Option<Pending> {
    if recording_paused() || delivery::bypassed() {
        return None;
    }

    let config = RocketeersConfig::current()?;

    if !config.outgoing_requests || !config.reports_in(laravel::config().app.env.as_str()) || !client::present(&config)
    {
        return None;
    }

    let execution = execution::current().filter(|execution| execution.sampled())?;

    Some(Pending {
        attempt: Attempt::default(),
        execution,
        endpoint: client::endpoint(&config),
        key: signature::ingest_key(config.token()?),
        started: Instant::now(),
        started_at: SystemTime::now(),
        answered: None,
    })
}

#[derive(Default)]
struct Fields {
    method: Option<String>,
    url: Option<String>,
    host: Option<String>,
    port: Option<u16>,
    status: Option<u16>,
    job: Option<String>,
}

impl Fields {
    fn into_attempt(self) -> Attempt {
        Attempt {
            method: self.method.unwrap_or_default(),
            url: self.url.unwrap_or_default(),
            host: self.host,
            port: self.port,
            status: self.status,
        }
    }
}

impl Visit for Fields {
    fn record_str(&mut self, field: &Field, value: &str) {
        match field.name() {
            "method" => self.method = Some(value.to_owned()),
            "url" => self.url = Some(value.to_owned()),
            "server.address" => self.host = Some(value.to_owned()),
            "job" => self.job = Some(value.to_owned()),
            _ => {}
        }
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.record_u64(field, u64::try_from(value).unwrap_or_default());
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        match field.name() {
            "server.port" => self.port = u16::try_from(value).ok(),
            "status" => self.status = u16::try_from(value).ok(),
            _ => {}
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if matches!(field.name(), "method" | "url" | "server.address" | "job") {
            self.record_str(field, &format!("{value:?}"));
        }
    }
}

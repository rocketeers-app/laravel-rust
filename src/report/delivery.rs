//! Gets a captured report to Rocketeers without holding up the response or the job: the reporter
//! hands it to `laravel::task::background`, which keeps the context and which the server and every
//! command wait for when they stop. Through a running agent when there is one, else posted directly;
//! a report the agent does not take is posted directly with the same `report_id`, so the server stores
//! it once. A delivery never fails and never panics outward, because the framework reports a failed
//! background task again, which would loop.

use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};

use serde_json::Value;

use super::client::{self, Posted};
use super::payload::Report;
use super::request::UserResolver;
use crate::config::RocketeersConfig;
use crate::support::redactor::Redactor;

/// Set in the agent's own process, which must never deliver to itself.
static BYPASS: AtomicBool = AtomicBool::new(false);

pub fn bypass(bypassed: bool) {
    BYPASS.store(bypassed, Ordering::SeqCst);
}

pub fn bypassed() -> bool {
    BYPASS.load(Ordering::SeqCst)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Transport {
    Agent,
    Direct(Posted),
}

#[derive(Clone, Default)]
pub struct Settings {
    pub user: Option<UserResolver>,
}

/// The reporter: capture now, deliver in the background.
pub fn report(error: &laravel::Error, settings: &Settings) {
    let Some(config) = RocketeersConfig::current() else {
        return;
    };

    if config.token().is_none() || !config.reports_in(laravel::config().app.env.as_str()) {
        return;
    }

    let report = Report::capture(error);
    let user = settings.user.clone();

    let delivery = {
        let report = report.clone();
        let config = config.clone();
        let user = user.clone();

        async move {
            CatchUnwind(Box::pin(deliver(report, config, user))).await;

            Ok(())
        }
    };

    if laravel::task::background(delivery).is_err() {
        std::thread::spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
                return;
            };

            runtime.block_on(CatchUnwind(Box::pin(deliver(report, config, None))));
        });
    }
}

/// Builds, redacts and sends one report.
pub async fn deliver(report: Report, config: RocketeersConfig, user: Option<UserResolver>) -> Transport {
    let payload = report.payload(user.as_ref()).await;
    let redactor = Redactor::new(&config.sensitive_fields);
    let json = serde_json::to_string(&Value::Object(redactor.redact_payload(&payload))).unwrap_or_default();

    if !bypassed() && config.ingest && crate::ingest::client::send_error(&config, report.trace_id(), &json).await {
        return Transport::Agent;
    }

    let Some(token) = config.token() else {
        return Transport::Direct(Posted::default());
    };

    Transport::Direct(client::post_report(&config.base_url(), token, json).await)
}

/// Turns a panic inside a delivery into `None` instead of letting it reach the framework.
struct CatchUnwind<F>(Pin<Box<F>>);

impl<F: Future> Future for CatchUnwind<F> {
    type Output = Option<F::Output>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        match catch_unwind(AssertUnwindSafe(|| self.0.as_mut().poll(cx))) {
            Ok(poll) => poll.map(Some),
            Err(_) => Poll::Ready(None),
        }
    }
}

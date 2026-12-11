//! The package's single entry point. Registered in `src/app.rs`:
//!
//! ```ignore
//! .with_providers(|providers| {
//!     providers.add(rocketeers::RocketeersServiceProvider::new().user::<User>());
//! })
//! ```
//!
//! Without a token, or in an environment that does not report, every hook it adds does nothing.

use laravel::config::{Config, Env};
use laravel::container::Registrar;
use laravel::event::Event;
use laravel::foundation::ServiceProvider;
use laravel::http::{Next, Request, Response, middleware};
use laravel::queue::events::JobFailed;
use laravel::time::ToSpan;

use crate::commands::agent::AgentCommand;
use crate::commands::test::TestCommand;
use crate::config::RocketeersConfig;
use crate::execution;
use crate::report::delivery::{self, Settings};
use crate::report::request::{self, UserResolver};

#[derive(Clone, Default)]
pub struct RocketeersServiceProvider {
    user: Option<UserResolver>,
}

impl RocketeersServiceProvider {
    pub fn new() -> Self {
        Self::default()
    }

    /// Report the logged-in user of this type with each error: its id, and the `email` and `name`
    /// fields of its serialized form.
    #[must_use]
    pub fn user<U>(mut self) -> Self
    where
        U: laravel::auth::Authenticatable + serde::Serialize,
    {
        self.user = Some(request::resolver::<U>());
        self
    }
}

impl ServiceProvider for RocketeersServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        let settings = Settings {
            user: self.user.clone(),
        };

        app.errors().report_all(move |error| delivery::report(error, &settings));
        app.middleware().prepend(remember_request);
        app.middleware().web(|group| {
            group.append(remember_request);
        });
        app.middleware().api(|group| {
            group.append(remember_request);
        });
        app.events().listen(remember_failed_job);
        app.commands().add::<TestCommand>();
        app.commands().add::<AgentCommand>();
        app.logging().layer(crate::ingest::layer::layer());
        app.ticks()
            .every(1.seconds(), flush_outgoing_requests)
            .name("rocketeers:flush")
            .run_on_shutdown();
    }
}

/// Hands the outgoing requests recorded so far to the agent, every second and once more at shutdown.
pub async fn flush_outgoing_requests() {
    crate::ingest::buffer::flush().await;
}

/// Keeps a clone of the request's parts in the execution for its reports. Registered globally, first,
/// so errors from later global middleware have the request too, and again in the `web` and `api`
/// groups, where the session and the logged-in user have been attached.
#[middleware]
pub async fn remember_request(request: Request, next: Next) -> Response {
    let Some(execution) = active().then(execution::current).flatten() else {
        return next.run(request).await;
    };

    let (parts, body) = request.into_http().into_parts();
    execution.set_parts(parts.clone());

    next.run(Request::from_http(laravel::axum::http::Request::from_parts(
        parts, body,
    )))
    .await
}

/// Runs in the job's context right before the framework reports a job's final failure, so the report
/// names the job.
pub async fn remember_failed_job(event: Event<JobFailed>) {
    if let Some(execution) = execution::current() {
        execution.set_job((&event.job).into());
    }
}

fn active() -> bool {
    RocketeersConfig::current()
        .is_some_and(|config| config.token().is_some() && config.reports_in(laravel::config().app.env.as_str()))
}

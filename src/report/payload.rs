//! The error report, in the fields `RocketeersLoggerHandler` and `LogJobException` send so Ship's
//! `LogError` reads both alike. It is captured in two steps: what only exists inside the reporter
//! (the context values, the moment) synchronously, the rest (request, user, code snippets) in the
//! background, where awaiting and reading files cost the response nothing.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;

use serde_json::{Map, Value, json};

use super::request::{self, UserResolver};
use super::trace;
use crate::execution::{self, Execution};
use crate::support::{time, uuid};

/// Monolog's error level, which the PHP package reports every error at.
pub const LEVEL: u16 = 400;

#[derive(Debug, Clone)]
pub struct Report {
    pub error: laravel::Error,
    pub report_id: String,
    pub context: Map<String, Value>,
    pub execution: Option<Arc<Execution>>,
    pub occurred_at: SystemTime,
    pub environment: String,
    pub app_url: String,
    pub base_path: PathBuf,
}

impl Report {
    /// Everything that has to be read while the reporter runs.
    pub fn capture(error: &laravel::Error) -> Self {
        let app = laravel::context::Context::current().map(|_| laravel::config().app.clone());

        Self {
            error: error.clone(),
            report_id: uuid::v4(),
            context: laravel::context::Context::current()
                .map(|_| laravel::context::all())
                .unwrap_or_default(),
            execution: execution::current(),
            occurred_at: SystemTime::now(),
            environment: app
                .as_ref()
                .map_or_else(|| "production".to_owned(), |app| app.env.as_str().to_owned()),
            app_url: app.as_ref().map_or_else(String::new, |app| app.url.clone()),
            base_path: app.map_or_else(|| PathBuf::from("."), |app| app.base_path),
        }
    }

    pub fn trace_id(&self) -> Option<&str> {
        self.execution.as_deref().map(Execution::trace_id)
    }

    /// The full payload, before redaction.
    pub async fn payload(&self, user: Option<&UserResolver>) -> Map<String, Value> {
        let origin = trace::origin(&self.error);
        let request = match self.execution.as_ref().and_then(|execution| execution.parts()) {
            Some(parts) => Some(request::fields(&parts, user).await),
            None => None,
        };
        let request = request.as_ref();
        let field = |name: &str| {
            request
                .and_then(|fields| fields.get(name))
                .cloned()
                .unwrap_or(Value::Null)
        };

        let mut payload = Map::new();
        payload.insert("channel".into(), json!(self.environment));
        payload.insert("environment".into(), json!(self.environment));
        payload.insert("code".into(), json!(self.error.status().as_u16()));
        payload.insert("exception".into(), json!(self.error.type_name()));
        payload.insert("message".into(), json!(self.error.to_string()));
        payload.insert("context".into(), self.context_value());
        payload.insert("datetime".into(), time::php_datetime(self.occurred_at));
        payload.insert("extra".into(), Value::Null);
        payload.insert("level".into(), json!(LEVEL));
        payload.insert("level_name".into(), json!("ERROR"));
        payload.insert(
            "file".into(),
            origin.as_ref().map_or(Value::Null, |(file, _)| json!(file)),
        );
        payload.insert(
            "line".into(),
            origin.as_ref().map_or(Value::Null, |(_, line)| json!(line.to_string())),
        );
        payload.insert(
            "trace".into(),
            trace::to_json(&trace::frames(&self.error), &self.base_path),
        );
        payload.insert("method".into(), field("method"));
        payload.insert(
            "url".into(),
            request
                .and_then(|fields| fields.get("url"))
                .cloned()
                .unwrap_or_else(|| json!(self.app_url)),
        );

        for name in ["querystring", "referrer"] {
            payload.insert(name.into(), field(name));
        }

        payload.insert(
            "headers".into(),
            request.map_or_else(|| json!({}), |_| field("headers")),
        );
        payload.insert(
            "cookies".into(),
            request.map_or_else(|| json!({}), |_| field("cookies")),
        );
        payload.insert("files".into(), json!([]));

        for name in [
            "inputs",
            "sessions",
            "user_id",
            "user_email",
            "user_name",
            "user_agent",
            "ip_address",
        ] {
            payload.insert(name.into(), field(name));
        }

        payload.insert("hostname".into(), json!(gethostname::gethostname().to_string_lossy()));
        payload.insert(
            "command".into(),
            json!(std::env::args().collect::<Vec<_>>().join(" ").trim()),
        );

        if let Some(job) = self.execution.as_ref().and_then(|execution| execution.job()) {
            payload.insert("connection".into(), json!(job.connection));
            payload.insert("queue".into(), json!(job.queue));
            payload.insert("job".into(), json!(job.name));
            payload.insert("body".into(), Value::Null);
        }

        payload.insert("report_id".into(), json!(self.report_id));

        payload
    }

    /// The context values, plus the error's chain of causes, which PHP keeps in the exception itself.
    fn context_value(&self) -> Value {
        let mut context = self.context.clone();
        let causes: Vec<Value> = self
            .error
            .chain()
            .skip(1)
            .map(|cause| json!(cause.to_string()))
            .collect();

        if !causes.is_empty() {
            context.insert("causes".into(), Value::Array(causes));
        }

        if context.is_empty() {
            Value::Null
        } else {
            Value::Object(context)
        }
    }
}
